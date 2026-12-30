//! Capture and verified coverage queries for a single local camera source.

#[cfg(all(unix, feature = "ffmpeg"))]
mod catalog;
#[cfg(all(unix, feature = "ffmpeg"))]
mod watch;

#[cfg(feature = "ffmpeg")]
mod media;
#[cfg(feature = "ffmpeg")]
mod mux;

#[cfg(all(
    target_os = "linux",
    any(feature = "archive", feature = "native-archive")
))]
mod archive;
#[cfg(all(target_os = "linux", feature = "archive"))]
mod samples;

#[cfg(feature = "ffmpeg")]
use argus_timeline::recording_gaps;
use std::env;
#[cfg(any(
    feature = "ffmpeg",
    all(target_os = "linux", feature = "native-fragment")
))]
use std::fs;
use std::io;
#[cfg(feature = "ffmpeg")]
use std::io::{ErrorKind, Read, Write};
#[cfg(feature = "ffmpeg")]
use std::ops::Range;
#[cfg(any(
    feature = "ffmpeg",
    all(target_os = "linux", feature = "native-archive")
))]
use std::path::Path;
#[cfg(any(
    feature = "ffmpeg",
    all(target_os = "linux", feature = "native-archive")
))]
use std::process::Command;
#[cfg(feature = "ffmpeg")]
use std::process::Stdio;
#[cfg(feature = "ffmpeg")]
use std::time::Duration;

#[cfg(any(
    feature = "ffmpeg",
    all(target_os = "linux", feature = "native-archive")
))]
fn worker_command() -> io::Result<Command> {
    // Linux keeps the running executable reachable even after an atomic
    // replacement. Its workers must speak the same private protocol.
    if cfg!(target_os = "linux") {
        Ok(Command::new("/proc/self/exe"))
    } else {
        env::current_exe().map(Command::new)
    }
}

#[cfg(all(
    target_os = "linux",
    any(feature = "native-fragment", feature = "archive")
))]
mod fragment;

#[cfg(any(
    feature = "ffmpeg",
    all(target_os = "linux", feature = "native-fragment")
))]
pub(crate) fn supported_step(duration: u64) -> bool {
    matches!(duration, 9000 | 6006 | 6000 | 3600 | 3003 | 3000)
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    #[cfg(all(target_os = "linux", feature = "native-fragment"))]
    if matches!(args.as_slice(), [action] if action == "native-worker90k") {
        return fragment::native::worker();
    }
    #[cfg(all(target_os = "linux", feature = "native-fragment"))]
    if let [action, path] = args.as_slice()
        && matches!(
            action.as_str(),
            "native-decode" | "native-check" | "native-poster" | "index-check" | "index-poster"
        )
    {
        let input = fs::File::open(path)?;
        if !input.metadata()?.is_file() {
            return Err(io::Error::other("expected a fragment file"));
        }
        let output = match action.as_str() {
            "native-decode" => fragment::native::Output::All,
            "native-poster" | "index-poster" => fragment::native::Output::First,
            _ => fragment::native::Output::None,
        };
        return fragment::native::decode(&input, output, action.starts_with("index-"));
    }
    #[cfg(all(
        target_os = "linux",
        feature = "native-archive",
        not(feature = "archive")
    ))]
    if let [action, dir, rest @ ..] = args.as_slice()
        && action == "native-verify"
    {
        return archive::query(Path::new(dir), action, rest);
    }
    #[cfg(feature = "ffmpeg")]
    return recorder(&args);
    #[cfg(all(
        not(feature = "ffmpeg"),
        target_os = "linux",
        feature = "native-fragment"
    ))]
    {
        let mut usage = "usage: argus-recorder (native-check|native-decode|native-poster|index-check|index-poster) FILE".to_owned();
        if cfg!(feature = "native-archive") {
            usage.push_str("\n       argus-recorder native-verify DIR [--parallel] [--ticks90k] (START END | --stdin)");
        }
        match args.as_slice() {
            [flag] if flag == "--help" || flag == "-h" => println!("{usage}"),
            [flag] if flag == "--version" => {
                println!("argus-recorder {} (native)", env!("CARGO_PKG_VERSION"));
            }
            _ => return Err(io::Error::other(usage)),
        }
        Ok(())
    }
    #[cfg(not(any(
        feature = "ffmpeg",
        all(target_os = "linux", feature = "native-fragment")
    )))]
    {
        let _ = args;
        Err(io::Error::other(
            "native recording requires Linux and the default features",
        ))
    }
}
#[cfg(feature = "ffmpeg")]
fn recorder(args: &[String]) -> io::Result<()> {
    match args {
        #[cfg(all(target_os = "linux", feature = "archive", feature = "native-fragment"))]
        [action, dir, args @ ..] if action == "native-verify" => {
            archive::query(Path::new(dir), action, args)
        }
        #[cfg(all(target_os = "linux", feature = "codec-shadow"))]
        [action, dir, start, end] if action == "shadow-export" => {
            archive::shadow_export(Path::new(dir), start, end)
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, config] if action == "check-config" => service_config(config).map(|_| ()),
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, config, volume] if action == "storage" => {
            service_config(config)?.storage(Path::new(volume))
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, name, config, volume, runtime] if action == "serve" => watch::service::serve(
            name,
            Path::new(config),
            Path::new(volume),
            Path::new(runtime),
        ),
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, dir] if action == "health" => {
            if !watch::service::health(Path::new(dir))? {
                std::process::exit(3);
            }
            Ok(())
        }
        [action, args @ ..] if action == "mux-worker90k" => mux::run(args),
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, args @ ..] if action == "decode-worker90k" && args.len() <= 1 => {
            archive::worker(args.first().map(Path::new), false)
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, path, mode] if action == "decode-worker90k" && mode == "adaptive" => {
            archive::worker(Some(Path::new(path)), true)
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, dir, count] if action == "schedule" => {
            samples::schedule(Path::new(dir), count.parse().map_err(io::Error::other)?)
        }
        [action, dir] if action == "demo" => {
            let dir = Path::new(dir);
            fs::create_dir(dir)?;
            demo(dir)?;
            verify(dir, Duration::ZERO..Duration::from_secs(5))
        }
        [action, dir] if action == "record" => {
            if Path::new(dir).join("archive").try_exists()? {
                return Err(io::Error::other(
                    "use a separate directory for standalone recordings",
                ));
            }
            fs::create_dir_all(dir)?;
            media::record(Path::new(dir), io::stdin().lock())
        }
        #[cfg(target_os = "linux")]
        [action] if action == "check-clip" => media::check_clip(),
        #[cfg(target_os = "linux")]
        [action, dir] if action == "import-clip" => media::import_clip(Path::new(dir)),
        #[cfg(all(unix, feature = "ffmpeg"))]
        [action, dir, socket, options @ ..] if action == "watch" => {
            watch::run(Path::new(dir), Path::new(socket), options)
        }
        #[cfg(all(unix, feature = "ffmpeg"))]
        [action, dir] if action == "recover" => watch::recover(Path::new(dir)),
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, dir, state, options @ ..] if action == "feed" => {
            let runtime = match options {
                [] => None,
                [flag, path] if flag == "--live" => Some(Path::new(path)),
                _ => {
                    return Err(io::Error::other(
                        "expected feed DIR STATE_DIR [--live CAMERA_RUNTIME]",
                    ));
                }
            };
            archive::feed(Path::new(dir), Path::new(state), runtime)
        }
        #[cfg(all(target_os = "linux", feature = "archive"))]
        [action, dir] if action == "migrate" => archive::migrate(Path::new(dir)),
        [action, dir, args @ ..]
            if matches!(
                action.as_str(),
                "verify" | "coverage" | "history" | "review"
            ) =>
        {
            query(Path::new(dir), action, args)
        }
        _ => Err(io::Error::other(
            "usage: argus-recorder demo NEW_DIR | record DIR < stream.ts | check-clip < export.mp4 | import-clip NEW_DIR < export.mp4 | verify DIR START_MS END_MS | watch DIR SOCKET [--segment-seconds N | --archive-fragments N [--sample-socket PATH | --adaptive-socket PATH]] [--idle-ms N] [--reserve-mib N] [--queue N] | recover DIR | migrate DIR | feed DIR STATE_DIR [--live CAMERA_RUNTIME] | (history|coverage|verify|review) DIR [--ticks90k] (START END | --stdin) | schedule PRIVATE_DIR COUNT | serve CAMERA CONFIG VOLUME RUNTIME | check-config CONFIG | storage CONFIG VOLUME | health CAMERA_RUNTIME",
        )),
    }
}

#[cfg(all(target_os = "linux", feature = "archive"))]
fn service_config(path: &str) -> io::Result<watch::service::Config> {
    match watch::service::Config::read(Path::new(path)) {
        Err(e) if e.kind() == ErrorKind::InvalidInput => {
            std::process::exit(watch::service::invalid_config(&e))
        }
        result => result,
    }
}

#[cfg(feature = "ffmpeg")]
fn query(dir: &Path, action: &str, args: &[String]) -> io::Result<()> {
    if dir.join("archive").try_exists()? {
        #[cfg(all(target_os = "linux", feature = "archive"))]
        return archive::query(dir, action, args);
        #[cfg(not(all(target_os = "linux", feature = "archive")))]
        return Err(io::Error::other("rebuild with --features archive on Linux"));
    }
    let [start, end] = args else {
        return Err(io::Error::other("expected START_MS END_MS"));
    };
    let window = time_window(start, end)?;
    if matches!(action, "history" | "review") {
        return Err(io::Error::other(format!(
            "{action} requires an archive directory"
        )));
    }
    if action == "coverage" {
        #[cfg(all(unix, feature = "ffmpeg"))]
        {
            let clips = catalog::intervals(dir, &window)?;
            return report_gaps(window, &clips);
        }
        #[cfg(not(unix))]
        return Err(io::Error::other("coverage requires Unix"));
    }
    verify(dir, window)
}

#[cfg(feature = "ffmpeg")]
fn time_window(start: &str, end: &str) -> io::Result<Range<Duration>> {
    let millis = |s: &str| {
        s.parse()
            .map(Duration::from_millis)
            .map_err(io::Error::other)
    };
    let window = millis(start)?..millis(end)?;
    if window.is_empty() {
        return Err(io::Error::other("expected START_MS < END_MS"));
    }
    Ok(window)
}

#[cfg(feature = "ffmpeg")]
fn demo(dir: &Path) -> io::Result<()> {
    // The generator owns the clock. Restarting at a later frame preserves the
    // original test pattern and PTS without sleeping or fabricating a gap.
    for (start, interrupt) in [(0, false), (20, true), (30, false)] {
        let mut generator = media::ffmpeg();
        generator.args(["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=10"]);
        if !interrupt {
            generator.args(["-frames:v", "20"]);
        }
        let mut source = generator
            .args(["-vf", &format!("trim=start_frame={start}")])
            .args([
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libx264",
                "-threads",
                "1",
            ])
            .args([
                "-bf",
                "0",
                "-g",
                "10",
                "-mpegts_copyts",
                "1",
                "-f",
                "mpegts",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stream = source
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing source pipe"))?;

        if interrupt {
            // Break this connection inside its second TS packet, before any picture.
            eprintln!("cutting the synthetic source, expecting FFmpeg to reject the input");
            let result = media::record(dir, (&mut stream).take(200));
            let killed = source.kill();
            source.wait()?;
            killed?;
            match result {
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    eprintln!("interrupted source rejected, reconnecting");
                }
                Err(e) => return Err(e),
                Ok(()) => return Err(io::Error::other("published a truncated stream")),
            }
        } else {
            let result = media::record(dir, stream);
            let status = source.wait()?;
            result?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "synthetic source failed: {status}"
                )));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "ffmpeg")]
fn verify(dir: &Path, window: Range<Duration>) -> io::Result<()> {
    let mut clips = Vec::new();
    let mut damaged = false;
    let mut directories = vec![dir.to_path_buf()];
    while let Some(folder) = directories.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir()
                && folder == dir
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.starts_with("hour-"))
            {
                directories.push(path);
                continue;
            }
            if !kind.is_file() || path.extension().is_none_or(|ext| ext != "mp4") {
                continue;
            }
            match media::decode(&path) {
                Ok(clip)
                    if entry.file_name() == media::filename(&clip).as_str()
                        && (folder == dir || folder == dir.join(media::hour(&clip))) =>
                {
                    clips.push(clip);
                }
                Ok(_) => {
                    damaged = true;
                    eprintln!("recording bounds disagree with {}", path.display());
                }
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    damaged = true;
                    eprintln!("unplayable {}: {e}", path.display());
                }
                Err(e) => return Err(e),
            }
        }
    }
    report_gaps(window, &clips)?;
    if damaged {
        return Err(io::Error::other("excluded damaged recordings"));
    }
    writeln!(io::stdout().lock(), "verified {} clips", clips.len())
}

#[cfg(feature = "ffmpeg")]
fn report_gaps(window: Range<Duration>, clips: &[Range<Duration>]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    for gap in recording_gaps(window, clips) {
        writeln!(
            out,
            "unknown {}..{} ms",
            gap.start.as_millis(),
            gap.end.as_millis()
        )?;
    }
    Ok(())
}
