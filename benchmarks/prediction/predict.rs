//! Single-reference, progressive Baseline H.264 prediction for the VM benchmark.
use rust_h264::{
    pps::{Pps, parse_pps},
    sps::{Sps, parse_sps},
};
use rusty_h264_common::{
    BitReader, YuvFrame,
    cavlc::{decode_residual_block_into, read_cbp_inter},
    deblock::{BlockInfo, MbBs, filter_frame_rows_pre, intra_mb_bs},
    inter::{MvNeighbor, mc_chroma, mc_luma, predict_mv},
    nal::{emulation_unprevent, split_annex_b},
    predict::{
        I16Mode, add_4x4_scan_at, chroma_mode_available, chroma_qp, chroma8x8_pred, luma16x16_pred,
    },
    transform::{DequantQp, inverse_quant_chroma_dc, inverse_quant_luma_dc_scan},
};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Default)]
pub(crate) struct Chain {
    state: Option<(Sps, Pps, u32)>,
    picture: Option<YuvFrame>,
    grid: Vec<Cell>,
    changes: Vec<Patch>,
    strengths: Vec<MbBs>,
    quantizers: Vec<u8>,
    pub(crate) moved: u64,
    pub(crate) residuals: u64,
}

#[derive(Clone, Copy, Default)]
struct Cell {
    mv: (i32, i32),
    intra: bool,
    patch: Option<usize>,
    counts: [u8; 24],
}
struct Patch {
    x: usize,
    y: usize,
    pixels: [u8; 384],
}

fn headers(au: &[u8], prev: Option<(Sps, Pps, u32)>) -> Result<(bool, &[u8], Sps, Pps, u32)> {
    let (mut sps, mut pps, mut slice) = (None, None, None);
    for n in split_annex_b(au) {
        if n[0] & 0x80 != 0 {
            return Err("invalid NAL header".into());
        }
        let payload = &n[1..];
        match n[0] & 31 {
            9 | 6 if slice.is_none() => (),
            7 if sps.is_none() && slice.is_none() => {
                sps = Some(parse_sps(&emulation_unprevent(payload))?);
            }
            8 if sps.is_some() && pps.is_none() && slice.is_none() => {
                pps = Some(parse_pps(&emulation_unprevent(payload), sps.as_ref())?);
            }
            kind @ (1 | 5) if slice.is_none() && n[0] & 0x60 != 0 => {
                slice = Some((kind == 5, payload));
            }
            _ => return Err("unsupported unit or multiple slices".into()),
        }
    }
    let (key, payload) = slice.ok_or("missing slice")?;
    let (s, p, expected) = if key {
        let s = sps.ok_or("no SPS")?;
        let p = pps.ok_or("no PPS")?;
        if s.profile_idc != 66
            || !s.frame_mbs_only_flag
            || s.max_num_ref_frames != 1
            || s.pic_order_cnt_type != 2
            || !(-12..=12).contains(&p.chroma_qp_index_offset)
            || p.chroma_qp_index_offset != p.second_chroma_qp_index_offset
            || s.log2_max_frame_num_minus4 > 12
            || p.seq_parameter_set_id != s.seq_parameter_set_id
            || p.num_slice_groups_minus1 != 0
            || p.entropy_coding_mode_flag
            || p.weighted_pred_flag
            || p.redundant_pic_cnt_present_flag
            || p.constrained_intra_pred_flag
            || p.transform_8x8_mode_flag
            || p.pic_scaling_matrix_present_flag
        {
            return Err("unsupported profile".into());
        }
        (s, p, 0)
    } else {
        if sps.is_some() || pps.is_some() {
            return Err("parameter change".into());
        }
        prev.ok_or("no reference")?
    };
    Ok((key, payload, s, p, expected))
}

impl Chain {
    pub(crate) fn picture(&mut self, au: &[u8]) -> Result<&YuvFrame> {
        let prev = self.state.take();
        let (key, payload, s, p, expected) = headers(au, prev)?;
        // The IDR decoder below reads the whole unit. Only parse its bounded
        // header here. With POC type 2 no picture-order fields follow frame_num.
        let header = if key {
            &payload[..payload.len().min(64)]
        } else {
            payload
        };
        let bytes = emulation_unprevent(header);
        let mut r = BitReader::new(&bytes);
        if r.read_ue()? != 0
            || !matches!((key, r.read_ue()?), (true, 2 | 7) | (false, 0 | 5))
            || r.read_ue()? != p.pic_parameter_set_id
            || r.read_bits(s.log2_max_frame_num_minus4 + 4)? != expected
        {
            return Err("invalid slice or reference discontinuity".into());
        }
        if key {
            if r.read_ue()? > 65535 {
                return Err("bad intra picture id".into());
            }
            r.skip_bits(1)?; // no_output_of_prior_pics_flag
            if r.read_bit()? {
                return Err("long-term reference".into());
            }
            let mut decoder = rusty_h264_decoder::Decoder::new();
            let frame = decoder
                .decode(au)
                .map_err(|e| format!("{e:?}"))?
                .ok_or("no opener")?;
            if frame.width != s.width() as usize
                || frame.height != s.height() as usize
                || frame.width == 0
                || frame.height == 0
            {
                return Err("invalid picture".into());
            }
            self.picture = Some(frame);
        } else {
            let refs = if r.read_bit()? {
                r.read_ue()?
            } else {
                p.num_ref_idx_l0_default_active_minus1
            };
            if refs != 0 || r.read_bit()? || r.read_bit()? {
                return Err("modified or multiple references".into());
            }
            let delta = r.read_se()?;
            let qp = 26i32
                .checked_add(p.pic_init_qp_minus26)
                .and_then(|base| base.checked_add(delta))
                .ok_or("invalid QP")?;
            let filter = filter_offsets(&mut r, &p)?;
            if !(0..=51).contains(&qp) {
                return Err("bad quantizer".into());
            }
            if s.frame_cropping_flag {
                // A complete skip run has no residual, no displacement and
                // zero boundary strength, including at cropped edges.
                let count =
                    (s.pic_width_in_mbs_minus1 + 1) * (s.pic_height_in_map_units_minus1 + 1);
                if r.read_ue()? != count {
                    return Err("coded slice requires uncropped planes".into());
                }
                trailing(&mut r)?;
            } else {
                self.inter(&mut r, qp, p.chroma_qp_index_offset, filter)?;
            }
        }
        let next = (expected + 1) % (1 << (s.log2_max_frame_num_minus4 + 4));
        self.state = Some((s, p, next));
        self.picture
            .as_ref()
            .ok_or_else(|| "missing reference".into())
    }

    fn inter(
        &mut self,
        reader: &mut BitReader,
        mut qp: i32,
        offset: i32,
        filter: Option<(i32, i32)>,
    ) -> Result<()> {
        let reference = self.picture.as_mut().ok_or("no reference")?;
        let cols = reference.width / 16;
        let total = cols * (reference.height / 16);
        self.changes.clear();
        self.strengths.clear();
        self.quantizers.clear();
        self.grid.clear();
        let mut addr = 0;
        let mut shift = (0, 0);
        while addr < total {
            let end = addr + reader.read_ue()? as usize;
            if end > total {
                return Err("skip beyond picture".into());
            }
            if addr == 0 && end == total {
                return trailing(reader);
            }
            while addr < total && addr <= end {
                let skipped = addr < end;
                let x = addr % cols;
                let y = addr / cols;
                let Prediction {
                    mv: (dx, dy),
                    cbp,
                    intra,
                } = prediction(reader, &self.grid, cols, skipped)?;
                self.grid.push(Cell {
                    mv: (dx, dy),
                    intra: intra.is_some(),
                    patch: None,
                    counts: [0; 24],
                });
                // Use a single axis translation only when it is integral on
                // all three planes. Reconstruct every exception separately.
                if addr == 0 && ((dx % 8 == 0 && dy == 0) || (dy % 8 == 0 && dx == 0)) {
                    shift = (dx, dy);
                }
                self.moved += u64::from((dx, dy) != (0, 0));
                if (dx, dy) != shift || cbp != 0 || intra.is_some() {
                    let mut patch = Patch {
                        x,
                        y,
                        pixels: [0; 384],
                    };
                    if let Some((luma, chroma)) = intra {
                        let context = Context {
                            reference,
                            grid: &self.grid,
                            changes: &self.changes,
                            cols,
                            shift,
                        };
                        patch.predict(&context, luma, chroma);
                    } else {
                        patch.motion(reference, dx, dy);
                    }
                    if cbp != 0 || intra.is_some() {
                        self.residuals += 1;
                        let delta = reader.read_se()?;
                        if !(-26..=25).contains(&delta) {
                            return Err("invalid QP delta".into());
                        }
                        qp = (qp + delta).rem_euclid(52);
                        patch.residual(reader, &mut self.grid, cols, cbp, qp, offset)?;
                    }
                    self.grid[addr].patch = Some(self.changes.len());
                    self.changes.push(patch);
                }
                if filter.is_some() {
                    self.quantizers.push(u8::try_from(qp)?);
                    self.strengths.push(strength(&self.grid, cols));
                }
                addr += 1;
            }
        }
        trailing(reader)?;
        apply(reference, shift, &self.changes);
        if let Some(offsets) = filter {
            deblock(
                reference,
                &self.quantizers,
                &self.strengths,
                offset,
                offsets,
            );
        }
        Ok(())
    }
}

// Motion vectors wrap modulo 2^16 in H.264 section 8.4.1.
fn add_delta(predicted: i32, delta: i32) -> i32 {
    let [lo, hi, _, _] = predicted.wrapping_add(delta).to_le_bytes();
    i16::from_le_bytes([lo, hi]).into()
}

struct Prediction {
    mv: (i32, i32),
    cbp: u32,
    intra: Option<(I16Mode, u8)>,
}

fn prediction(
    reader: &mut BitReader,
    grid: &[Cell],
    cols: usize,
    skipped: bool,
) -> Result<Prediction> {
    let addr = grid.len();
    let (x, y) = (addr % cols, addr / cols);
    let mv = |i: usize| MvNeighbor {
        mv: grid[i].mv,
        ref_idx: if grid[i].intra { -1 } else { 0 },
        available: true,
    };
    let left = if x == 0 {
        MvNeighbor::NONE
    } else {
        mv(addr - 1)
    };
    let top = if y == 0 {
        MvNeighbor::NONE
    } else {
        mv(addr - cols)
    };
    let diagonal = if y == 0 {
        MvNeighbor::NONE
    } else if x + 1 < cols {
        mv(addr - cols + 1)
    } else if x > 0 {
        mv(addr - cols - 1)
    } else {
        MvNeighbor::NONE
    };
    let (mut dx, mut dy) = predict_mv(left, top, diagonal, 0);
    let mut intra = None;
    let mut cbp = 0;
    if skipped {
        let zero = |v: MvNeighbor| !v.available || (v.ref_idx == 0 && v.mv == (0, 0));
        if zero(left) || zero(top) {
            dx = 0;
            dy = 0;
        }
    } else {
        match reader.read_ue()? {
            0 => {
                dx = add_delta(dx, reader.read_se()?);
                dy = add_delta(dy, reader.read_se()?);
                cbp = read_cbp_inter(reader)?;
            }
            kind @ 6..=29 => {
                let mode = kind - 6;
                let luma = I16Mode::from_id(mode);
                let chroma = u8::try_from(reader.read_ue()?)?;
                if !luma.available(y != 0, x != 0)
                    || chroma > 3
                    || !chroma_mode_available(chroma, y != 0, x != 0)
                {
                    return Err("invalid intra mode".into());
                }
                intra = Some((luma, chroma));
                cbp = 15 * (mode / 12) + 16 * ((mode / 4) % 3);
                dx = 0;
                dy = 0;
            }
            kind => {
                return Err(format!("unsupported P partition {kind} at {addr}").into());
            }
        }
    }

    Ok(Prediction {
        mv: (dx, dy),
        cbp,
        intra,
    })
}

fn apply(reference: &mut YuvFrame, shift: (i32, i32), changes: &[Patch]) {
    let cols = reference.width / 16;
    // A later block can reference any earlier position in the old image.
    // Commit only once every prediction and the trailing bits are valid.
    if shift != (0, 0) {
        for (data, width, units) in [
            (&mut reference.y, reference.width, 4),
            (&mut reference.u, reference.width / 2, 8),
            (&mut reference.v, reference.width / 2, 8),
        ] {
            if shift.1 != 0 {
                let rows = (shift.1.unsigned_abs() as usize / units).min(data.len() / width - 1);
                let offset = rows * width;
                let end = data.len() - offset;
                if shift.1 > 0 {
                    data.copy_within(offset.., 0);
                    for row in (end..data.len()).step_by(width) {
                        data.copy_within(row - width..row, row);
                    }
                } else {
                    data.copy_within(..end, offset);
                    for row in (width..=offset).step_by(width) {
                        data.copy_within(..width, row);
                    }
                }
                continue;
            }
            let step = (shift.0.unsigned_abs() as usize / units).min(width);
            for row in data.chunks_exact_mut(width) {
                if shift.0 > 0 {
                    let edge = row[width - 1];
                    row.copy_within(step.., 0);
                    row[width - step..].fill(edge);
                } else {
                    let edge = row[0];
                    row.copy_within(..width - step, step);
                    row[..step].fill(edge);
                }
            }
        }
    }
    for patch in changes {
        for (dst, src, n) in [
            (&mut reference.y, &patch.pixels[..256], 16),
            (&mut reference.u, &patch.pixels[256..320], 8),
            (&mut reference.v, &patch.pixels[320..], 8),
        ] {
            let stride = cols * n;
            let at = patch.y * n * stride + patch.x * n;
            for (row, source) in src.chunks_exact(n).enumerate() {
                dst[at + row * stride..][..n].copy_from_slice(source);
            }
        }
    }
}

// Intra blocks use the already reconstructed edges of this picture.
// Inter blocks must still see the previous picture until the last block.
struct Context<'a> {
    reference: &'a YuvFrame,
    grid: &'a [Cell],
    changes: &'a [Patch],
    cols: usize,
    shift: (i32, i32),
}
impl Context<'_> {
    fn edges<const N: usize>(
        &self,
        x: usize,
        y: usize,
        plane: &[u8],
        base: usize,
    ) -> ([u8; N], [u8; N], u8) {
        let pixel = |px: usize, py: usize| {
            let cell = &self.grid[(py / N) * self.cols + px / N];
            if let Some(index) = cell.patch {
                return self.changes[index].pixels[base + (py % N) * N + px % N];
            }
            let width = self.cols * N;
            let units = if N == 16 { 4 } else { 8 };
            let (dx, dy) = (self.shift.0 / units, self.shift.1 / units);
            let rx = px.saturating_add_signed(dx as isize).min(width - 1);
            let ry = py
                .saturating_add_signed(dy as isize)
                .min(plane.len() / width - 1);
            plane[ry * width + rx]
        };
        let (a, b) = (x * N, y * N);
        let top = if y == 0 {
            [128; N]
        } else {
            std::array::from_fn(|i| pixel(a + i, b - 1))
        };
        let left = if x == 0 {
            [128; N]
        } else {
            std::array::from_fn(|i| pixel(a - 1, b + i))
        };
        let corner = if x == 0 || y == 0 {
            128
        } else {
            pixel(a - 1, b - 1)
        };
        (top, left, corner)
    }
}

impl Patch {
    fn motion(&mut self, reference: &YuvFrame, dx: i32, dy: i32) {
        let (x, y) = (self.x, self.y);
        let (w, h) = (reference.width, reference.height);
        mc_luma(
            &reference.y,
            w,
            h,
            x * 16,
            y * 16,
            16,
            16,
            dx,
            dy,
            &mut self.pixels[..256],
        );
        for (plane, dst) in [&reference.u, &reference.v]
            .into_iter()
            .zip(self.pixels[256..].as_chunks_mut::<64>().0)
        {
            mc_chroma(plane, w / 2, h / 2, x * 8, y * 8, 8, 8, dx, dy, dst);
        }
    }

    fn predict(&mut self, ctx: &Context, luma: I16Mode, chroma: u8) {
        let (x, y) = (self.x, self.y);
        let (top, left, corner) = ctx.edges(x, y, &ctx.reference.y, 0);
        self.pixels[..256].copy_from_slice(&luma16x16_pred(
            luma,
            y != 0,
            x != 0,
            &top,
            &left,
            corner,
        ));
        for (plane, start) in [(&ctx.reference.u, 256), (&ctx.reference.v, 320)] {
            let (top, left, corner) = ctx.edges(x, y, plane, start);
            self.pixels[start..start + 64].copy_from_slice(&chroma8x8_pred(
                chroma,
                y != 0,
                x != 0,
                &top,
                &left,
                corner,
            ));
        }
    }

    fn residual(
        &mut self,
        reader: &mut BitReader,
        grid: &mut [Cell],
        cols: usize,
        cbp: u32,
        qp: i32,
        offset: i32,
    ) -> Result<()> {
        let addr = grid.len() - 1;
        let qy = u8::try_from(qp)?;
        let intra = grid[addr].intra;
        let mut luma = [0; 16];
        if intra {
            let nc = neighbors(
                (self.x != 0).then(|| grid[addr - 1].counts[3]),
                (self.y != 0).then(|| grid[addr - cols].counts[12]),
            );
            let mut scan = [0; 16];
            decode_residual_block_into::<16, 16>(reader, nc, &mut scan)?;
            luma = inverse_quant_luma_dc_scan(&scan, qy, None);
        }
        let mut dc = [[0; 4]; 2];
        let qc = chroma_qp(u8::try_from((qp + offset).clamp(0, 51))?);
        let luma_pattern = cbp & 0x0f;
        for plane in 0..3 {
            if plane == 0 && !intra && luma_pattern == 0 {
                continue;
            }
            if plane > 0 && cbp < 16 {
                break;
            }
            if plane == 1 && cbp >= 16 {
                for dc_value in &mut dc {
                    decode_residual_block_into::<4, 4>(reader, -1, dc_value)?;
                    *dc_value = inverse_quant_chroma_dc(dc_value, qc);
                }
            }
            let (side, base, quant) = match plane {
                0 => (4, 0, qy),
                1 => (2, 16, qc),
                _ => (2, 20, qc),
            };
            let levels: &[i32] = if plane == 0 { &luma } else { &dc[plane - 1] };
            let scale = DequantQp::flat(quant).in_scan_order();
            for j in 0..levels.len() {
                let coded = if plane == 0 {
                    luma_pattern & (1 << (j / 4)) != 0
                } else {
                    cbp >= 32
                };
                let x = j % 2 + 2 * ((j / 4) % 2);
                let y = (j / 2) % 2 + 2 * (j / 8);
                let block = base + x + y * side;
                let dc_value = levels[block - base];
                let mut scan = [0; 16];
                if coded {
                    let left = if x > 0 {
                        Some(grid[addr].counts[block - 1])
                    } else if self.x > 0 {
                        Some(grid[addr - 1].counts[block + side - 1])
                    } else {
                        None
                    };
                    let top = if y > 0 {
                        Some(grid[addr].counts[block - side])
                    } else if self.y > 0 {
                        Some(grid[addr - cols].counts[block + side * (side - 1)])
                    } else {
                        None
                    };
                    let nc = neighbors(left, top);
                    grid[addr].counts[block] = if plane == 0 && !intra {
                        decode_residual_block_into::<16, 16>(reader, nc, &mut scan)?
                    } else {
                        decode_residual_block_into::<15, 16>(reader, nc, &mut scan)?
                    };
                }
                if grid[addr].counts[block] == 0 && dc_value == 0 {
                    continue;
                }
                let at = base * 16 + y * 4 * side * 4 + x * 4;
                if plane == 0 && !intra {
                    add_4x4_scan_at::<false>(&scan, &scale, 0, &mut self.pixels, at, side * 4);
                } else {
                    add_4x4_scan_at::<true>(
                        &scan,
                        &scale,
                        dc_value,
                        &mut self.pixels,
                        at,
                        side * 4,
                    );
                }
            }
        }
        Ok(())
    }
}

fn trailing(r: &mut BitReader) -> Result<()> {
    if r.more_rbsp_data() || !r.read_bit()? || r.bit_len() - r.bit_pos() > 7 {
        return Err("invalid stop bit".into());
    }
    Ok(())
}

fn neighbors(left: Option<u8>, top: Option<u8>) -> i32 {
    match (left, top) {
        (Some(l), Some(t)) => (l + t).div_ceil(2).into(),
        (l, t) => l.or(t).unwrap_or(0).into(),
    }
}

fn filter_offsets(reader: &mut BitReader, pps: &Pps) -> Result<Option<(i32, i32)>> {
    if pps.deblocking_filter_control_present_flag {
        match reader.read_ue()? {
            1 => return Ok(None),
            0 | 2 => (), // With one slice there are no slice boundaries.
            _ => return Err("invalid filter".into()),
        }
    } else {
        return Ok(Some((0, 0)));
    }
    let alpha = reader.read_se()?;
    let beta = reader.read_se()?;
    if !(-6..=6).contains(&alpha) || !(-6..=6).contains(&beta) {
        return Err("bad filter offsets".into());
    }
    Ok(Some((2 * alpha, 2 * beta)))
}

// With one reference and a single vector per macroblock only external
// edges can have a motion discontinuity. H.264 section 8.7.2.1.
fn strength(grid: &[Cell], cols: usize) -> MbBs {
    let addr = grid.len() - 1;
    let cell = &grid[addr];
    if cell.intra {
        return intra_mb_bs(addr % cols, addr / cols, false);
    }
    let mut edges = MbBs::default();
    for (side, stride, step, neighbor, available) in [
        (&mut edges.v, 1, 4, 1, !addr.is_multiple_of(cols)),
        (&mut edges.h, 4, 1, cols, addr >= cols),
    ] {
        if available {
            let other = &grid[addr - neighbor];
            let motion = u8::from(
                cell.mv.0.abs_diff(other.mv.0) >= 4 || cell.mv.1.abs_diff(other.mv.1) >= 4,
            );
            for (segment, value) in side[0].iter_mut().enumerate() {
                let i = segment * step;
                *value = if other.intra {
                    4
                } else if cell.counts[i] | other.counts[i + 3 * stride] != 0 {
                    2
                } else {
                    motion
                };
            }
        }
        for (edge, group) in side.iter_mut().enumerate().skip(1) {
            for (segment, value) in group.iter_mut().enumerate() {
                let i = segment * step + edge * stride;
                if cell.counts[i] | cell.counts[i - stride] != 0 {
                    *value = 2;
                }
            }
        }
    }
    edges
}

fn deblock(frame: &mut YuvFrame, qp: &[u8], bs: &[MbBs], chroma: i32, (alpha, beta): (i32, i32)) {
    let cols = frame.width / 16;
    let rows = frame.height / 16;
    // The precomputed-strength kernel takes only bs from BlockInfo.
    let info = BlockInfo {
        bs,
        w4: cols * 4,
        inter: &[],
        nnz: &[],
        mv: &[],
        ref_id: &[],
        mv1: &[],
        ref_id1: &[],
        t8x8: &[],
        poc0: &[],
        poc1: &[],
        kind: &[],
    };
    filter_frame_rows_pre(
        &mut frame.y,
        &mut frame.u,
        &mut frame.v,
        cols,
        rows,
        0..rows,
        qp,
        chroma,
        alpha,
        beta,
        &info,
    );
}
