use super::{Codec, Run, invalid};
use rusty_h264_common::YuvFrame;
use std::fs::File;
use std::io::{self, Write};
use std::ops::Range;

pub(crate) enum Picture {
    Avc(YuvFrame),
    Hevc(rusty_h265::Frame),
}

enum Decoder {
    Avc(Box<rusty_h264_decoder::Decoder>),
    Hevc(Box<rusty_h265::Decoder>),
}

pub(crate) struct Native<'a> {
    run: Run<'a>,
    decoder: Decoder,
    data: Vec<u8>,
    flushed: bool,
    order: Option<Box<Order>>,
    next_pts: u64,
    pending: std::collections::BTreeMap<u64, YuvFrame>,
    depth: Option<u8>,
    dimensions: Option<(usize, usize)>,
}

fn check_rate(step: u32, units: u64, scale: u32) -> io::Result<()> {
    if units == 0 || scale == 0 || units * 90_000 != u64::from(scale) * u64::from(step) {
        return Err(invalid("encoded frame rate differs from fragment"));
    }
    Ok(())
}

#[derive(Default)]
struct Order {
    context: h264_reader::Context,
    count: u32,
    composition: bool,
    indexed: bool,
    poc_zero: bool,
    refs: u32,
    max_references: u32,
    slice_key: Option<(u8, Option<u32>, u16, bool)>,
}

impl Order {
    fn hevc(&mut self, unit: &[u8], kind: u8, picture: &mut bool) -> io::Result<()> {
        if unit[0] & 1 != 0 || unit[1] != 1 || (self.count != 0 && matches!(kind, 32..=34)) {
            return Err(invalid("changed HEVC parameters or layer"));
        }
        if kind < 32 {
            let first_slice = unit[2] & 0x80 != 0;
            let allowed = matches!((self.count == 0, kind), (true, 19 | 20) | (false, 0 | 1))
                || (self.indexed && self.count != 0 && matches!(kind, 6..=9 | 21));
            if first_slice == *picture || (*picture && !OVERLAP) || (first_slice && !allowed) {
                return Err(invalid("unsupported HEVC picture order"));
            }
            if first_slice {
                *picture = true;
                self.count += 1;
            }
        }
        Ok(())
    }

    fn avc(&mut self, unit: &[u8], picture: u32) -> io::Result<()> {
        use h264_reader::nal::{
            Nal, RefNal,
            pps::PicParameterSet,
            slice::{DecRefPicMarking, SliceFamily, SliceHeader},
            sps::{ChromaFormat, PicOrderCntType},
        };
        let nal = RefNal::new(unit, &[], true);
        let kind = unit[0] & 31;
        match kind {
            8 if self.count == 0 => {
                let pps = PicParameterSet::from_bits(&self.context, nal.rbsp_bits())
                    .map_err(|_| invalid("bad AVC picture parameters"))?;
                self.context.put_pic_param_set(pps);
            }
            1 | 5 => {
                let (slice, sps, pps) = SliceHeader::from_bits(
                    &self.context,
                    &mut nal.rbsp_bits(),
                    nal.header().map_err(|_| invalid("bad AVC header"))?,
                    None,
                )
                .map_err(|_| invalid("bad AVC slice"))?;
                self.max_references = sps.max_num_ref_frames;
                let first = self.count == picture;
                let reference = unit[0] & 0x60 != 0;
                let key = (
                    pps.pic_parameter_set_id.id(),
                    slice.idr_pic_id,
                    slice.frame_num,
                    reference,
                );
                let opener = picture == 0;
                let mask = (1_u32 << (sps.log2_max_frame_num_minus4 + 4)) - 1;
                self.poc_zero = matches!(sps.pic_order_cnt, PicOrderCntType::TypeZero { .. });
                let reordered = (self.composition || self.indexed) && self.poc_zero;
                if !(reordered || matches!(sps.pic_order_cnt, PicOrderCntType::TypeTwo))
                    || !matches!(sps.chroma_info.chroma_format, ChromaFormat::YUV420)
                    || sps.chroma_info.bit_depth_luma_minus8 != 0
                    || sps.chroma_info.bit_depth_chroma_minus8 != 0
                    || (slice.first_mb_in_slice == 0) != first
                    || (!first && (!OVERLAP || self.slice_key != Some(key)))
                    || (first && u32::from(slice.frame_num) != (self.refs & mask))
                    || !(reordered
                        && !opener
                        && kind == 1
                        && (matches!(slice.slice_type.family, SliceFamily::P | SliceFamily::B)
                            || (self.indexed && matches!(slice.slice_type.family, SliceFamily::I)))
                        || matches!(
                            (
                                opener,
                                kind,
                                slice.slice_type.family,
                                slice.dec_ref_pic_marking
                            ),
                            (
                                true,
                                5,
                                SliceFamily::I,
                                Some(DecRefPicMarking::Idr {
                                    long_term_reference_flag: false,
                                    ..
                                })
                            ) | (
                                false,
                                1,
                                SliceFamily::P,
                                Some(DecRefPicMarking::SlidingWindow)
                            )
                        ))
                {
                    return Err(invalid("unsupported or broken AVC picture order"));
                }
                if first {
                    self.refs += u32::from(reference);
                    self.slice_key = Some(key);
                    self.count += 1;
                }
            }
            6 | 9 | 10 | 11 | 12 => {}
            _ => return Err(invalid("unexpected AVC unit")),
        }
        Ok(())
    }
}

fn avc_rate(unit: &[u8], step: u32, order: Option<&mut Order>) -> io::Result<()> {
    use h264_reader::nal::{
        Nal, RefNal,
        sps::{FrameMbsFlags, SeqParameterSet},
    };
    let sps = SeqParameterSet::from_bits(RefNal::new(unit, &[], true).rbsp_bits())
        .map_err(|_| invalid("bad AVC sequence parameters"))?;
    if !matches!(sps.frame_mbs_flags, FrameMbsFlags::Frames) {
        return Err(invalid("expected progressive AVC"));
    }
    if step != 1 {
        let timing = sps
            .vui_parameters
            .as_ref()
            .and_then(|v| v.timing_info.as_ref())
            .ok_or_else(|| invalid("missing encoded frame rate"))?;
        check_rate(
            step,
            2 * u64::from(timing.num_units_in_tick),
            timing.time_scale,
        )?;
    }
    if let Some(state) = order {
        if state.count != 0 {
            return Err(invalid("changed AVC parameters"));
        }
        if sps.pic_width_in_mbs_minus1 >= 256
            || sps.pic_height_in_map_units_minus1 >= 144
            || sps.log2_max_frame_num_minus4 > 12
            || sps.max_num_ref_frames > 16
        {
            return Err(invalid("oversized AVC sequence"));
        }
        state.context.put_seq_param_set(sps);
    }
    Ok(())
}

fn hevc_rate(unit: &[u8], step: u32, order: Option<&Order>) -> io::Result<()> {
    let rbsp = rusty_h265::nal::unescape(&unit[2..]);
    let sps = rusty_h265::ps::parse_sps(&rbsp.data)
        .map_err(|_| invalid("bad HEVC sequence parameters"))?;
    if let Some(state) = order
        && (sps.max_sub_layers_minus1 != 0
            || (!state.composition && !state.indexed && sps.ordering[0].max_num_reorder_pics != 0)
            || sps.ordering[0].max_dec_pic_buffering_minus1 > 15
            || sps.width > 4096
            || sps.height > 2304
            || sps.chroma_format_idc != 1
            || !(sps.bit_depth_luma == 8 || (OVERLAP && sps.bit_depth_luma == 10))
            || sps.bit_depth_chroma != sps.bit_depth_luma)
    {
        return Err(invalid("unsupported HEVC sequence"));
    }
    if step == 1 {
        return Ok(());
    }
    let timing = sps
        .vui
        .filter(|v| v.timing_info_present)
        .ok_or_else(|| invalid("missing encoded frame rate"))?;
    check_rate(step, u64::from(timing.num_units_in_tick), timing.time_scale)
}

fn annex_b(mut data: &mut [u8], step: u32, mut order: Option<&mut Order>) -> io::Result<()> {
    let start = order.as_ref().map_or(0, |o| o.count);
    while !data.is_empty() {
        let (prefix, tail) = data
            .split_first_chunk_mut::<4>()
            .ok_or_else(|| invalid("short AVC prefix"))?;
        let len = u32::from_be_bytes(*prefix) as usize;
        *prefix = [0, 0, 0, 1];
        let (unit, rest) = tail
            .split_at_mut_checked(len)
            .ok_or_else(|| invalid("bad AVC length"))?;
        if unit.first().is_some_and(|b| b & 31 == 7) {
            avc_rate(unit, step, order.as_deref_mut())?;
        } else if let Some(state) = order.as_deref_mut() {
            if unit.is_empty() {
                return Err(invalid("empty AVC unit"));
            }
            state.avc(unit, start)?;
        }
        data = rest;
    }
    if order.is_some_and(|o| o.count != start + 1) {
        return Err(invalid("expected one AVC picture"));
    }
    Ok(())
}

fn append_unit(data: &mut Vec<u8>, unit: &[u8]) -> io::Result<()> {
    if (data.len() + 4 + unit.len()) as u64 > super::MAX_BYTES {
        return Err(invalid("expanded AVC fragment too large"));
    }
    let len = u32::try_from(unit.len()).map_err(|_| invalid("oversized AVC unit"))?;
    data.extend_from_slice(&len.to_be_bytes());
    data.extend_from_slice(unit);
    Ok(())
}

fn append_avc(
    sample: &super::Sample<'_>,
    data: &mut Vec<u8>,
    first: bool,
    order: Option<&mut Order>,
) -> io::Result<()> {
    let offset = data.len();
    let config;
    if sample.video.four_byte_lengths() {
        data.resize(offset + sample.size, 0);
        sample.read_into(&mut data[offset..])?;
        config = first && sample.video.needs_config(&data[offset..])?;
    } else {
        let mut raw = vec![0; sample.size];
        sample.read_into(&mut raw)?;
        config = first && sample.video.needs_config(&raw)?;
        let mut bytes = raw.as_slice();
        while !bytes.is_empty() {
            let (unit, tail) = sample.video.unit(bytes)?;
            append_unit(data, unit)?;
            bytes = tail;
        }
    }
    if config {
        let end = data.len();
        sample.video.parameters(|unit| append_unit(data, unit))?;
        data[offset..].rotate_left(end - offset);
    }
    annex_b(&mut data[offset..], sample.duration, order)
}

fn push_hevc(
    sample: &super::Sample<'_>,
    buffer: &mut Vec<u8>,
    first: bool,
    mut order: Option<&mut Order>,
    decoder: &mut rusty_h265::Decoder,
) -> io::Result<()> {
    if buffer.len() < sample.size {
        buffer.resize(sample.size, 0);
    }
    let data = &mut buffer[..sample.size];
    sample.read_into(data)?;
    if first && sample.video.needs_config(data)? {
        sample.video.parameters(|unit| {
            if (unit[0] >> 1) & 63 == 33 {
                hevc_rate(unit, sample.duration, order.as_deref())?;
            }
            decoder
                .push_nal(unit, None)
                .map_err(|_| invalid("bad HEVC parameter set"))
        })?;
    }
    let mut bytes = &data[..];
    let mut pts = Some(sample.pts);
    let mut picture = false;
    while !bytes.is_empty() {
        let (unit, tail) = sample.video.unit(bytes)?;
        let kind = (unit[0] >> 1) & 63;
        if let Some(order) = order.as_deref_mut() {
            order.hevc(unit, kind, &mut picture)?;
        }
        if kind == 33 {
            hevc_rate(unit, sample.duration, order.as_deref())?;
        }
        decoder
            .push_nal(unit, pts.take())
            .map_err(|_| invalid("bad HEVC unit"))?;
        bytes = tail;
    }
    Ok(())
}

impl<'a> Native<'a> {
    pub(crate) fn open(file: &'a File) -> io::Result<Self> {
        let run = if OVERLAP {
            Run::read_timed(file, true)?
        } else {
            Run::read(file)?
        };
        let decoder = match run.video.id {
            Codec::H264 => Decoder::Avc(Box::new(rusty_h264_decoder::Decoder::new())),
            Codec::Hevc => Decoder::Hevc(Box::default()),
        };
        Ok(Self {
            next_pts: run.start,
            pending: std::collections::BTreeMap::new(),
            depth: None,
            run,
            decoder,
            data: Vec::new(),
            flushed: false,
            order: None,
            dimensions: None,
        })
    }

    fn pull(&mut self) -> io::Result<Option<Picture>> {
        loop {
            if !self.pending.is_empty()
                && let Some(frame) = self.pending.remove(&self.next_pts)
            {
                return Ok(Some(Picture::Avc(frame)));
            }
            if let Decoder::Hevc(decoder) = &mut self.decoder {
                match decoder.next_frame() {
                    Ok(frame) => return Ok(Some(Picture::Hevc(frame))),
                    Err(rusty_h265::Error::Again | rusty_h265::Error::Eof) => {}
                    Err(_) => return Err(invalid("native HEVC decode failed")),
                }
            }
            let origin = self.run.start;
            let first = self.run.pts == origin;
            let reordered = self.run.flags & 0x800 != 0;
            let Some(sample) = self.run.sample()? else {
                match &mut self.decoder {
                    Decoder::Avc(decoder) => return Ok(decoder.flush().map(Picture::Avc)),
                    Decoder::Hevc(decoder) if !self.flushed => {
                        self.flushed = true;
                        decoder.flush();
                        continue;
                    }
                    Decoder::Hevc(decoder) => {
                        let stats = &decoder.stats;
                        if stats.errors != 0 || stats.generated_refs != 0 || stats.sei_mismatch != 0
                        {
                            return Err(invalid("native HEVC error or substitution"));
                        }
                        return Ok(None);
                    }
                }
            };
            match &mut self.decoder {
                Decoder::Avc(decoder) => {
                    self.data.clear();
                    append_avc(&sample, &mut self.data, first, self.order.as_deref_mut())?;
                    let output = decoder
                        .decode(&self.data)
                        .map_err(|_| invalid("native AVC decode failed"))?;
                    if reordered
                        || self
                            .order
                            .as_ref()
                            .is_some_and(|state| state.indexed && state.poc_zero)
                    {
                        let frame = output.ok_or_else(|| invalid("missing AVC picture"))?;
                        let pts =
                            u64::try_from(sample.pts).map_err(|_| invalid("invalid AVC time"))?;
                        let index = (pts - origin) / u64::from(sample.duration);
                        if u64::try_from(decoder.last_poc()).ok() != index.checked_mul(2)
                            || pts < self.next_pts
                        {
                            return Err(invalid("AVC order differs from presentation time"));
                        }
                        if pts == self.next_pts {
                            return Ok(Some(Picture::Avc(frame)));
                        }
                        if self.pending.len() >= 16 || self.pending.insert(pts, frame).is_some() {
                            return Err(invalid("duplicate or excessive AVC reordering"));
                        }
                    } else if let Some(frame) = output {
                        return Ok(Some(Picture::Avc(frame)));
                    }
                }
                Decoder::Hevc(decoder) => {
                    push_hevc(
                        &sample,
                        &mut self.data,
                        first,
                        self.order.as_deref_mut(),
                        decoder,
                    )?;
                }
            }
        }
    }

    pub(crate) fn next(&mut self) -> io::Result<Option<(Picture, u64)>> {
        let Some(frame) = self.pull()? else {
            self.run.finish(&self.span())?;
            return Ok(None);
        };
        let pts = self.next_pts;
        let dims = match &frame {
            Picture::Avc(f) => (f.width, f.height),
            Picture::Hevc(f) => {
                let p = &f.picture;
                if self.order.is_some()
                    && u64::try_from(f.poc).ok()
                        != (pts - self.run.start).checked_div(u64::from(self.run.duration))
                {
                    return Err(invalid("unexpected HEVC picture order"));
                }
                if f.pts.and_then(|t| u64::try_from(t).ok()) != Some(pts)
                    || !(p.bit_depth_luma == 8 || (OVERLAP && p.bit_depth_luma == 10))
                    || p.bit_depth_chroma != p.bit_depth_luma
                    || *self.depth.get_or_insert(p.bit_depth_luma) != p.bit_depth_luma
                    || p.chroma_format_idc != 1
                {
                    return Err(invalid("native HEVC format or time differs"));
                }
                (f.width, f.height)
            }
        };
        let (w, h) = dims;
        if w == 0
            || h == 0
            || w % 2 != 0
            || h % 2 != 0
            || *self.dimensions.get_or_insert(dims) != dims
        {
            return Err(invalid("invalid or changing native dimensions"));
        }
        self.next_pts = pts
            .checked_add(u64::from(self.run.duration))
            .filter(|&p| p <= self.run.pts)
            .ok_or_else(|| invalid("extra native picture"))?;
        Ok(Some((frame, pts)))
    }

    pub(crate) fn recycle(&mut self, frame: Picture) {
        if let (Decoder::Avc(decoder), Picture::Avc(f)) = (&mut self.decoder, frame) {
            decoder.recycle_frame(f);
        }
    }

    pub(crate) fn span(&self) -> Range<u64> {
        self.run.start..self.next_pts
    }
}

const OVERLAP: bool = option_env!("ARGUS_FRAME_OVERLAP_BUILD").is_some();

fn sample_luma(
    grid: &mut Vec<u8>,
    width: usize,
    height: usize,
    pixel: impl Fn(usize, usize) -> u8,
) {
    for row in 0..27 {
        let top = (4 * row + 1) * height / (4 * 27);
        let bottom = (4 * row + 3) * height / (4 * 27);
        for col in 0..48 {
            let left = (4 * col + 1) * width / (4 * 48);
            let right = (4 * col + 3) * width / (4 * 48);
            let sum = u16::from(pixel(left, top))
                + u16::from(pixel(right, top))
                + u16::from(pixel(left, bottom))
                + u16::from(pixel(right, bottom));
            grid.push(u8::try_from((sum + 2) / 4).unwrap_or_default());
        }
    }
}

fn sample_avc(grid: &mut Vec<u8>, frame: &YuvFrame) {
    sample_luma(grid, frame.width, frame.height, |x, y| {
        frame.y[y * frame.width + x]
    });
}

fn sample_hevc(grid: &mut Vec<u8>, picture: &rusty_h265::Picture) {
    let (left, top, w, h) = picture.crop;
    let shift = picture.bit_depth_luma - 8;
    sample_luma(grid, w, h, |x, y| {
        u8::try_from(picture.planes[0].get(left + x, top + y) >> shift).unwrap_or_default()
    });
}

struct AvcOutput {
    span: Range<u64>,
    count: usize,
    w: usize,
    h: usize,
}

fn ordered_avc<'a>(
    decoder: &mut Native<'a>,
    mut file: &'a File,
    mut output: Option<&mut dyn Write>,
    first_only: bool,
    mut grid: Option<&mut Vec<u8>>,
) -> io::Result<Option<AvcOutput>> {
    use std::io::Seek;
    let run = &mut decoder.run;
    if !OVERLAP
        || !matches!(run.video.id, Codec::H264)
        || run.flags & 0x800 != 0
        || run.unsent > 512
    {
        return Ok(None);
    }
    let mut state = Order {
        indexed: run.indexed,
        ..Default::default()
    };
    let mut data = Vec::new();
    while let Some(sample) = run.sample()? {
        append_avc(&sample, &mut data, state.count == 0, Some(&mut state))?;
        if state.max_references != 1 || state.poc_zero {
            file.rewind()?;
            let indexed = run.indexed;
            *run = Run::read_timed(file, OVERLAP)?;
            run.indexed = indexed;
            return Ok(None);
        }
    }
    let mut dimensions = None;
    let mut count = 0;
    let mut status = Ok(());
    let mut avc = rusty_h264_decoder::Decoder::new();
    let frames = avc
        .decode_stream_threaded_sink(&data, 2, |frame| {
            count += 1;
            if status.is_err() {
                return;
            }
            let (w, h) = (frame.width, frame.height);
            if w == 0
                || h == 0
                || w % 2 != 0
                || h % 2 != 0
                || *dimensions.get_or_insert((w, h)) != (w, h)
            {
                status = Err(invalid("invalid or changing native dimensions"));
            } else if let Some(g) = &mut grid {
                sample_avc(g, &frame);
            }
            if status.is_ok()
                && (!first_only || count == 1)
                && let Some(writer) = &mut output
            {
                for plane in [&frame.y, &frame.u, &frame.v] {
                    if let Err(error) = writer.write_all(plane) {
                        status = Err(error);
                        break;
                    }
                }
            }
        })
        .map_err(|_| invalid("overlapped AVC decode failed"))?;
    status?;
    let (w, h) = dimensions.ok_or_else(|| invalid("no native pictures"))?;
    if frames != count || frames != state.count as usize {
        return Err(invalid("wrong AVC picture count"));
    }
    let end = run
        .start
        .checked_add(u64::from(run.duration) * u64::from(state.count))
        .ok_or_else(|| invalid("AVC time overflow"))?;
    let span = run.start..end;
    run.finish(&span)?;
    Ok(Some(AvcOutput {
        span,
        count: frames,
        w,
        h,
    }))
}

fn verify(file: &File) -> io::Result<Range<u64>> {
    let mut decoder = Native::open(file)?;
    if let Some(result) = ordered_avc(&mut decoder, file, None, false, None)? {
        return Ok(result.span);
    }
    decoder.order = Some(Box::new(Order {
        composition: decoder.run.flags & 0x800 != 0,
        ..Default::default()
    }));
    while let Some((frame, _)) = decoder.next()? {
        decoder.recycle(frame);
    }
    let span = decoder.span();
    if span.is_empty() {
        return Err(invalid("no native pictures"));
    }
    Ok(span)
}

pub(crate) fn worker() -> io::Result<()> {
    use std::io::Read;
    use std::os::fd::AsFd;
    let mut channel = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut request = [0];
    while channel.read(&mut request)? != 0 {
        if request != [super::VERIFY] {
            return Err(invalid("native worker requires verification request"));
        }
        let input = File::open("/proc/self/fd/0")?;
        let mut reply = [0; super::REPLY];
        match verify(&input) {
            Ok(span) => {
                reply[..8].copy_from_slice(&span.start.to_le_bytes());
                reply[8..16].copy_from_slice(&span.end.to_le_bytes());
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) =>
            {
                eprintln!("native verification failed: {e}");
            }
            Err(e) => return Err(e),
        }
        channel.write_all(&reply)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    None,
    First,
    All,
}

fn report(count: u64, w: usize, h: usize, span: Range<u64>, indexed: bool) -> io::Result<()> {
    if indexed {
        if span != (0..count) {
            return Err(invalid("picture index does not match frame count"));
        }
        eprintln!("frames={count} width={w} height={h} indexed");
    } else {
        eprintln!(
            "frames={count} width={w} height={h} start90={} end90={}",
            span.start, span.end
        );
    }
    Ok(())
}

pub(crate) fn decode(file: &File, mode: Output, indexed: bool) -> io::Result<()> {
    let pixels = mode != Output::None;
    let mut decoder = Native::open(file)?;
    decoder.run.indexed = indexed;
    let mut output = io::stdout().lock();
    let mut grid = (indexed
        && mode == Output::First
        && decoder.run.unsent <= 1800
        && std::env::var("ARGUS_POSTER_GRID").as_deref() == Ok("48x27"))
    .then(|| b"AGLUMA01".to_vec());
    let writer = pixels.then_some(&mut output as &mut dyn Write);
    if let Some(AvcOutput { span, count, w, h }) = ordered_avc(
        &mut decoder,
        file,
        writer,
        mode == Output::First,
        grid.as_mut(),
    )? {
        if let Some(data) = grid {
            output.write_all(&data)?;
        }
        return report(count as u64, w, h, span, indexed);
    }
    if mode != Output::All || OVERLAP {
        decoder.order = Some(Box::new(Order {
            composition: decoder.run.flags & 0x800 != 0,
            indexed,
            ..Default::default()
        }));
    }
    let mut buf = Vec::new();
    let mut count = 0_u64;
    while let Some((frame, _)) = decoder.next()? {
        if let Some(data) = &mut grid {
            match &frame {
                Picture::Avc(f) => sample_avc(data, f),
                Picture::Hevc(f) => sample_hevc(data, &f.picture),
            }
        }
        if mode == Output::All || (mode == Output::First && count == 0) {
            match &frame {
                Picture::Avc(f) => {
                    for plane in [&f.y, &f.u, &f.v] {
                        output.write_all(plane)?;
                    }
                }
                Picture::Hevc(f) => {
                    buf.clear();
                    f.write_yuv(&mut buf);
                    output.write_all(&buf)?;
                }
            }
        }
        decoder.recycle(frame);
        count += 1;
    }
    let (w, h) = decoder
        .dimensions
        .ok_or_else(|| invalid("no native pictures"))?;
    let span = decoder.span();
    if let Some(data) = grid {
        output.write_all(&data)?;
    }
    if decoder.depth == Some(10) {
        eprint!("depth=10 ");
    }
    report(count, w, h, span, indexed)
}

#[test]
fn luma_grid_keeps_spatial_order_and_averages_edges() {
    let mut g = Vec::new();
    sample_luma(
        &mut g,
        96,
        54,
        |x, y| if x == 95 && y >= 52 { 200 } else { 40 },
    );
    assert_eq!(g.len(), 1296);
    assert!(g[..1295].iter().all(|&v| v == 40));
    assert_eq!(g[1295], 120);
    sample_luma(&mut g, 16, 16, |x, y| if x < 8 && y < 8 { 80 } else { 190 });
    assert_eq!(g[1296], 80);
    assert_eq!(g[1296 + 23], 80);
    assert_eq!(g[1296 + 24], 190);
    assert_eq!(g[1296 + 14 * 48], 190);
}

#[test]
fn motion_samples_crop_hevc_and_agree_at_eight_and_ten_bits() {
    for depth in [8, 10] {
        let mut picture = rusty_h265::Picture::new(112, 64, 1, depth, depth);
        picture.crop = (8, 4, 96, 54);
        for y in 4..58 {
            for x in 8..104 {
                let value = if y < 6 && x < 10 { 218 } else { 50 };
                picture.planes[0].set(x, y, value << (depth - 8));
            }
        }
        let mut grid = Vec::new();
        sample_hevc(&mut grid, &picture);
        assert_eq!(grid.len(), 1296);
        assert_eq!(grid[0], 218);
        assert!(grid[1..].iter().all(|&v| v == 50));
    }
}

#[test]
fn multi_unit_avc_preserves_escaped_bytes() -> io::Result<()> {
    let mut data = [0, 0, 0, 5, 0x06, 0, 0, 3, 1, 0, 0, 0, 2, 0x65, 0x80];
    annex_b(&mut data, 9000, None)?;
    assert_eq!(data, [0, 0, 0, 1, 0x06, 0, 0, 3, 1, 0, 0, 0, 1, 0x65, 0x80]);
    assert!(annex_b(&mut [0, 0, 0, 2, 0x65], 9000, None).is_err());
    assert!(annex_b(&mut [0, 0, 0, 1, 0x65, 0], 9000, None).is_err());
    Ok(())
}
