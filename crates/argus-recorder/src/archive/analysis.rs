//! One cooperative local subscriber per camera. Only the recorder owns the
//! listening socket; a decoder can provide pixels but cannot publish a verdict.
use rustix::fs::{SealFlags, fcntl_get_seals};
use rustix::io::Errno;
use rustix::net::{
    self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};
use rustix::process::geteuid;
use std::fs::{self, File};
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

pub(super) const PIXELS: u64 = 3840 * 2160;
pub(super) const SEALS: SealFlags = SealFlags::WRITE
    .union(SealFlags::GROW)
    .union(SealFlags::SHRINK)
    .union(SealFlags::SEAL);

pub(super) const CREDITS: u64 = 3;

pub(super) fn batch_size(count: u32, w: u32, h: u32) -> Option<u64> {
    let pixels = u64::from(w) * u64::from(h);
    if !(1..=2).contains(&count)
        || !(1..=PIXELS).contains(&pixels)
        || !w.is_multiple_of(2)
        || !h.is_multiple_of(2)
    {
        return None;
    }
    Some(12 + u64::from(count) * (8 + pixels * 3 / 2))
}

// Both sockets use SOCK_SEQPACKET. A descriptor and its identity travel
// atomically, even when the recipient closes or stops reading.
pub(super) fn send(socket: &impl AsFd, packet: &[u8], file: &File) -> bool {
    let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut storage);
    let files = [file.as_fd()];
    control.push(SendAncillaryMessage::ScmRights(&files))
        && net::sendmsg(
            socket,
            &[IoSlice::new(packet)],
            &mut control,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        ) == Ok(packet.len())
}

// The verdict is mandatory. A missing, truncated or invalid attachment
// forfeits only the optional offer. rustix closes every unused descriptor.
pub(super) fn receive(socket: &impl AsFd, reply: &mut [u8]) -> io::Result<Option<File>> {
    let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut storage);
    let message = rustix::io::retry_on_intr(|| {
        net::recvmsg(
            socket,
            &mut [IoSliceMut::new(reply)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )
    })?;
    if message.bytes != reply.len() || message.flags.contains(ReturnFlags::TRUNC) {
        return Err(super::invalid("incomplete decoder verdict"));
    }
    let mut entries = control.drain();
    if !message.flags.contains(ReturnFlags::CTRUNC)
        && let Some(RecvAncillaryMessage::ScmRights(mut files)) = entries.next()
        && let Some(fd) = files.next()
        && files.next().is_none()
        && entries.next().is_none()
        && fcntl_get_seals(&fd).is_ok_and(|flags| flags.contains(SEALS))
    {
        let file = File::from(fd);
        let mut header = [[0; 4]; 3];
        if file.read_exact_at(header.as_flattened_mut(), 0).is_ok() {
            let [count, w, h] = header.map(u32::from_le_bytes);
            if let Some(size) = batch_size(count, w, h)
                && file.metadata().is_ok_and(|m| m.len() == size)
            {
                return Ok(Some(file));
            }
        }
    }
    Ok(None)
}

struct Peer {
    socket: OwnedFd,
    sent: u64,
    acknowledged: u64,
}

impl Peer {
    fn receipts(&mut self) -> bool {
        // Drop the connection on malformed, unsolicited or reordered receipts.
        // Even a flood of messages can cost at most four nonblocking reads.
        for _ in 0..=CREDITS {
            let mut receipt = [0; 8];
            let result = net::recvmsg(
                &self.socket,
                &mut [IoSliceMut::new(&mut receipt)],
                &mut RecvAncillaryBuffer::default(),
                RecvFlags::DONTWAIT,
            );
            match result {
                Err(Errno::AGAIN) => break,
                Ok(m)
                    if m.bytes == receipt.len()
                        && !m.flags.intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
                        && self.acknowledged < self.sent
                        && u64::from_le_bytes(receipt) == self.acknowledged + 1 =>
                {
                    self.acknowledged += 1;
                }
                _ => return false,
            }
        }
        true
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Offer {
    #[default]
    Idle,
    Disabled,
    Queued,
    Full,
    Failed,
}

pub(super) struct Publisher {
    path: PathBuf,
    epoch: [u8; 16],
    identity: (u64, u64),
    listener: OwnedFd,
    peer: Option<Peer>,
}

fn endpoint(path: &Path) -> io::Result<(u64, u64)> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.nlink() != 1 || meta.uid() != geteuid().as_raw() {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    Ok((meta.dev(), meta.ino()))
}

fn remove(path: &Path, identity: (u64, u64)) -> io::Result<()> {
    if endpoint(path)? != identity {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    fs::remove_file(path)
}

const FLAGS: SocketFlags = SocketFlags::CLOEXEC.union(SocketFlags::NONBLOCK);

impl Publisher {
    pub(super) fn open(source: &Path, epoch: [u8; 16]) -> io::Result<Self> {
        let dir = source.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let meta = fs::symlink_metadata(dir)?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let path = dir.join("analysis.sock");
        let addr = SocketAddrUnix::new(&path)?;
        let socket = || net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None);
        let listener = socket()?;
        match net::bind(&listener, &addr) {
            Err(Errno::ADDRINUSE) => {
                // A preserved runtime directory may contain a socket left by
                // an unclean exit. Reclaim only under the camera writer lock.
                let old = endpoint(&path)?;
                if net::connect(socket()?, &addr) != Err(Errno::CONNREFUSED) {
                    return Err(io::ErrorKind::AddrInUse.into());
                }
                remove(&path, old)?;
                net::bind(&listener, &addr)?;
            }
            result => result?,
        }
        let publisher = Self {
            identity: endpoint(&path)?,
            path,
            epoch,
            listener,
            peer: None,
        };
        net::listen(&publisher.listener, 1)?;
        Ok(publisher)
    }

    pub(super) fn ready(&mut self) -> bool {
        if self.peer.as_mut().is_some_and(|p| !p.receipts()) {
            self.peer = None;
        }
        if let Some(peer) = &self.peer {
            return peer.sent - peer.acknowledged < CREDITS;
        }
        // A feed can exit before its first offer. Give a queued replacement
        // one turn without letting connection churn stall verification.
        for _ in 0..2 {
            let Ok(socket) = net::accept_with(&self.listener, FLAGS) else {
                break;
            };
            let mut peer = Peer {
                socket,
                sent: 0,
                acknowledged: 0,
            };
            if net::sockopt::socket_peercred(&peer.socket).is_ok_and(|c| c.uid == geteuid())
                && peer.receipts()
            {
                self.peer = Some(peer);
                return true;
            }
        }
        false
    }

    pub(super) fn publish(&mut self, file: Option<&File>, identity: [u64; 6]) -> Offer {
        let Some(peer) = &mut self.peer else {
            return Offer::Idle;
        };
        if peer.sent - peer.acknowledged == CREDITS {
            return Offer::Full;
        }
        let Some(file) = file else {
            return Offer::Failed;
        };
        let mut packet = [0; 80];
        packet[64..].copy_from_slice(&self.epoch);
        packet[..8].copy_from_slice(b"ARGUSF1\n");
        peer.sent += 1;
        packet[8..16].copy_from_slice(&peer.sent.to_le_bytes());
        for (dst, value) in packet[16..64]
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(identity)
        {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        if send(&peer.socket, &packet, file) {
            Offer::Queued
        } else {
            self.peer = None;
            Offer::Failed
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        if let Err(e) = remove(&self.path, self.identity) {
            eprintln!("event=analysis_cleanup_skipped kind={:?}", e.kind());
        }
    }
}

// This is transport credit only. A durable result receipt is a separate
// exchange with the model worker, potentially much later.
pub(super) struct Subscriber {
    address: SocketAddrUnix,
    socket: Option<OwnedFd>,
    serial: u64,
}

impl Subscriber {
    pub(super) fn new(runtime: &Path) -> io::Result<Option<Self>> {
        let address = match SocketAddrUnix::new(runtime.join("analysis.sock")) {
            Ok(addr) => addr,
            Err(Errno::NAMETOOLONG) => {
                eprintln!("event=analysis_disabled reason=socket_path_too_long");
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        Ok(Some(Self {
            address,
            socket: None,
            serial: 0,
        }))
    }

    pub(super) fn publication_ready(&self) -> bool {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        let Some(socket) = &self.socket else {
            return false;
        };
        let mut fds = [PollFd::new(socket, PollFlags::IN)];
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 1_000_000,
        };
        matches!(poll(&mut fds, Some(&wait)), Ok(1)) && fds[0].revents().contains(PollFlags::IN)
    }

    pub(super) fn take(&mut self, epoch: &[u8; 16]) -> io::Result<Option<([u64; 6], File)>> {
        let socket = if let Some(socket) = &self.socket {
            socket
        } else {
            let socket = net::socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
            match net::connect(&socket, &self.address) {
                Ok(()) => {}
                Err(Errno::NOENT | Errno::CONNREFUSED | Errno::AGAIN | Errno::PROTOTYPE) => {
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }
            if net::sockopt::socket_peercred(&socket)?.uid != geteuid() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.serial = 0;
            self.socket.insert(socket)
        };
        let mut packet = [0; 80];
        let file = match receive(socket, &mut packet) {
            Ok(Some(file)) => file,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            _ => {
                self.socket = None;
                return Ok(None);
            }
        };
        self.serial += 1;
        let serial = self.serial.to_le_bytes();
        if &packet[..8] != b"ARGUSF1\n" || packet[8..16] != serial || &packet[64..] != epoch {
            return Err(super::invalid(
                "unexpected analysis peer, sequence or archive epoch",
            ));
        }
        let mut identity = [0; 6];
        for (value, bytes) in identity.iter_mut().zip(packet[16..64].as_chunks::<8>().0) {
            *value = u64::from_le_bytes(*bytes);
        }
        // A clean producer exit can leave more sealed files in the receive
        // queue. Drain those even though the peer no longer needs credit.
        match net::send(socket, &serial, SendFlags::NOSIGNAL) {
            Ok(8) | Err(Errno::PIPE | Errno::CONNRESET | Errno::NOTCONN) => {}
            _ => self.socket = None,
        }
        Ok(Some((identity, file)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fs::{MemfdFlags, fcntl_add_seals, memfd_create};
    use std::io::Write;

    #[test]
    fn a_late_publication_remains_readable_after_the_readiness_check() -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = std::env::temp_dir().join(format!("argus-offer-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let epoch = [3; 16];
        let mut publisher = Publisher::open(&dir.join("source.sock"), epoch)?;
        let mut subscriber = Subscriber::new(&dir)?.ok_or(io::ErrorKind::InvalidInput)?;
        assert!(subscriber.take(&epoch)?.is_none());
        assert!(publisher.ready());
        assert!(!subscriber.publication_ready());

        let mut batch = File::from(memfd_create("late", MemfdFlags::ALLOW_SEALING)?);
        batch.write_all(&[1_u32, 2, 2].map(u32::to_le_bytes).concat())?;
        batch.write_all(&91_u64.to_le_bytes())?;
        batch.write_all(&[11, 12, 13, 14, 128, 129])?;
        fcntl_add_seals(&batch, SEALS)?;
        let key = [4, 720, 78, 91, 6091, 2];
        assert!(matches!(
            publisher.publish(Some(&batch), key),
            Offer::Queued
        ));
        assert!(subscriber.publication_ready());
        let (arrived, file) = subscriber.take(&epoch)?.ok_or(io::ErrorKind::NotFound)?;
        assert_eq!(arrived, key);
        let mut pixels = [0; 6];
        file.read_exact_at(&mut pixels, 20)?;
        assert_eq!(pixels, [11, 12, 13, 14, 128, 129]);
        assert!(!subscriber.publication_ready());
        drop(publisher);
        fs::remove_dir(dir)
    }

    #[test]
    fn malformed_verdict_fails_but_bad_attachments_cost_only_the_offer() -> io::Result<()> {
        let (tx, rx) = net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
        let verdict = b"valid";
        for bad in [b"vali".as_slice(), b"valid+extra"] {
            assert_eq!(net::send(&tx, bad, SendFlags::empty())?, bad.len());
            assert!(receive(&rx, &mut [0; 5]).is_err());
        }

        // A 2x2 I420 frame has four luma bytes and two chroma bytes.
        for (count, length, sealed, keep) in [
            (1, 26, true, true),
            (1, 25, true, false),
            (1, 27, true, false),
            (1, 26, false, false),
            (2, 26, true, false),
            (8, 26, true, false),
        ] {
            let mut file = File::from(memfd_create(
                "batch-test",
                MemfdFlags::ALLOW_SEALING | MemfdFlags::CLOEXEC,
            )?);
            file.write_all(&[1_u32, 2, 2].map(u32::to_le_bytes).concat())?;
            file.set_len(length)?;
            if sealed {
                fcntl_add_seals(&file, SEALS)?;
            }
            let files = [file.as_fd(); 8];
            let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(8))];
            let mut control = SendAncillaryBuffer::new(&mut storage);
            assert!(control.push(SendAncillaryMessage::ScmRights(&files[..count])));
            assert_eq!(
                net::sendmsg(
                    &tx,
                    &[IoSlice::new(verdict)],
                    &mut control,
                    SendFlags::empty()
                )?,
                verdict.len()
            );
            let mut reply = [0; 5];
            let batch = receive(&rx, &mut reply)?;
            assert_eq!(&reply, verdict);
            assert_eq!(batch.is_some(), keep, "{count} {length} {sealed}");
        }
        Ok(())
    }

    #[test]
    fn receipts_require_one_exact_sequence_number_and_no_rights() -> io::Result<()> {
        let (tx, socket) =
            net::socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
        let mut peer = Peer {
            socket,
            sent: 1,
            acknowledged: 0,
        };
        let ack = 1_u64.to_le_bytes();
        for malformed in [&ack[..7], &[ack, ack].concat(), &2_u64.to_le_bytes()] {
            assert_eq!(
                net::send(&tx, malformed, SendFlags::empty())?,
                malformed.len()
            );
            assert!(!peer.receipts());
        }
        assert!(send(&tx, &ack, &File::open("/dev/null")?));
        assert!(!peer.receipts());
        assert_eq!(peer.acknowledged, 0);
        assert_eq!(net::send(&tx, &ack, SendFlags::empty())?, ack.len());
        assert!(peer.receipts());
        assert_eq!(peer.acknowledged, 1);
        assert_eq!(net::send(&tx, &ack, SendFlags::empty())?, ack.len());
        assert!(!peer.receipts());
        Ok(())
    }
}
