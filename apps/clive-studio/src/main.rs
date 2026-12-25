use clive::{Change, Directory, Edit, Export, Media, Preset, Project, Result, Scan, Track};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    io::{self, IsTerminal, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "clive-studio MEDIA_DIR WORK_DIR <command>
  doctor
  apply PROJECT REVISION [EDIT.json|-] [--dry-run]
  undo|redo PROJECT REVISION [--dry-run]
  upgrade PROJECT REVISION
  show PROJECT [--edit]
  render PROJECT preview|cpu-fallback|mp4 OUT [FIRST_FRAME END_FRAME] [--crf N] [--audio-kbps N]
  render PROJECT m4a OUT.m4a [FIRST_SAMPLE END_SAMPLE] [--audio-kbps N]
  render PROJECT wav OUT.wav [FIRST_SAMPLE END_SAMPLE]
  assemble PROJECT OUT.webm RANGE.webm RANGE.webm [...]
  probe FILE
  scan video FILE START_MS END_MS STEP_MS [--page OFFSET COUNT] [--cache]
  scan audio FILE START_MS END_MS WINDOW_MS SILENCE_DB [--page OFFSET COUNT] [--cache]
  sheet FILE START_MS END_MS STEP_MS OUT.png
  levels FILE THRESHOLD_DB JOIN_MS
  cuts FILE NUM/DEN
  compare video REFERENCE NUM/DEN ID FILE OFFSET_MS ... [--range FIRST END]...
  align REFERENCE FILE [AT_MS]
  compare REFERENCE FILE RADIUS_MS [CENTER_MS]
  compare REFERENCE --windows START_MS END_MS WINDOW_MS RADIUS_MS FILE CENTER_MS ...
  sync PROJECT EXPORT
  trace PROJECT FRAME
  verify PROJECT EXPORT [--range FIRST END] [--reference FILE] [--from-ms MS]
  check FILE
  frame FILE TIME_MS WIDTH OUT.png
  transcribe FILE TIME_MS LENGTH_MS OUT.srt

Use paths relative to MEDIA_DIR for FILE, REFERENCE and source file fields, e.g. host/take.wav.
Keep projects, edit files, exports and outputs directly in WORK_DIR. Avoid symlinks and hidden names.
Use doctor for available presets. Preview and cpu-fallback write WebM with VP9 and Opus.
MP4 uses VP9 and AAC. M4A uses AAC. WAV is 24-bit PCM.
VP9 CRF is 0..63 (lower is better). Opus and AAC target 32..192 kbps (default 96).
Use a .clive project filename. Pipe one edit, pass - for interactive stdin or supply EDIT.json.
Read revision and edit together with show PROJECT. Add --edit for just the JSON accepted by apply.
On a mic with gain_db, set gate with threshold_db, attack_ms, hold_ms and release_ms to mute idle audio.
Use storyline to order clips with attached sounds and B-roll. Show includes the resolved layout.
Set master_limiter to \"off\" or {\"ceiling_db\":-6} (default 0.72 linear).
Set max_true_peak_db to reject renders above a decoded dBTP limit. Inspect peaks with check.
Omit id for new shots. Keep assigned IDs when editing. Labels are optional and may repeat.";

fn video_rate(rate: &str) -> Result<[u64; 2]> {
    rate.split_once('/')
        .and_then(|(n, d)| Some([n.parse().ok()?, d.parse().ok()?]))
        .ok_or_else(|| "use NUM/DEN for the frame rate, for example 30000/1001".into())
}

fn scan_range(start: &str, end: &str, step: &str) -> Result<Scan> {
    Ok(Scan {
        start_ms: start.parse()?,
        end_ms: end.parse()?,
        step_ms: step.parse()?,
    })
}

fn render_options(name: &str, tail: &[String]) -> Result<(Export, Option<[u64; 2]>)> {
    let preset = match name {
        "preview" => Preset::Preview,
        "cpu-fallback" => Preset::CpuFallback,
        "wav" => Preset::Wav,
        "mp4" => Preset::Mp4,
        "m4a" => Preset::M4a,
        "mp3" => return Err("MP3 encoding is unavailable. Use m4a or wav".into()),
        "h264" => return Err("H.264 encoding is unavailable. The mp4 preset uses VP9".into()),
        _ => return Err("choose preview, cpu-fallback, wav, mp4 or m4a".into()),
    };
    let mut args = tail.iter().map(String::as_str);
    let span = if tail.first().is_some_and(|s| s.parse::<i128>().is_ok()) {
        let mut endpoint = || {
            args.next()
                .and_then(|s| s.parse().ok())
                .ok_or("provide both range endpoints as nonnegative integers")
        };
        Some([endpoint()?, endpoint()?])
    } else {
        None
    };
    let (mut crf, mut kbps) = (None, None);
    while let Some(flag) = args.next() {
        let value = args.next().unwrap_or_default();
        match flag {
            "--crf" if crf.is_none() => crf = Some(value.parse().map_err(|_| "use --crf 0..63")?),
            "--audio-kbps" if kbps.is_none() => {
                kbps = Some(value.parse().map_err(|_| "use --audio-kbps 32..192")?)
            }
            _ => return Err(format!("unknown or repeated render option: {flag}").into()),
        }
    }
    Ok((preset.configure(crf, kbps)?, span))
}

fn execute(args: &[String]) -> Result<Value> {
    if args == ["doctor"] {
        return Media::bundled()?.doctor();
    }
    let [media, work, cmd, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let src = Directory::open(Path::new(media))?;
    let dst = Directory::open(Path::new(work))?;
    if cmd == "upgrade" {
        let [name, rev] = rest else {
            return Err(USAGE.into());
        };
        let revision = rev.parse()?;
        let upgraded = Project::upgrade(&dst, name, revision)?;
        return Ok(json!({"revision":revision, "upgraded":upgraded}));
    }
    if cmd == "show" {
        let [name, flags @ ..] = rest else {
            return Err(USAGE.into());
        };
        if !flags.is_empty() && flags != ["--edit"] {
            return Err(USAGE.into());
        }
        let p = Project::load(&dst, name)?;
        if flags == ["--edit"] {
            return Ok(serde_json::to_value(p.edit())?);
        }
        return Ok(
            json!({"revision":p.revision,"frames":p.edit().frames()?,"samples":p.edit().sample_count()?,"edit":p.edit(),"log":p.log(),"layout":p.edit().layout()?}),
        );
    }
    let tools = Media::bundled()?;
    match (cmd.as_str(), rest) {
        ("apply" | "undo" | "redo", [name, rev, tail @ ..]) => {
            let revision = rev.parse()?;
            let dry = tail.last().is_some_and(|s| s == "--dry-run");
            let change = match (cmd.as_str(), &tail[..tail.len() - usize::from(dry)]) {
                ("apply", [file]) if file != "-" => Change::Apply(Edit::load(&dst, file)?),
                ("apply", []) if io::stdin().is_terminal() => {
                    return Err("pipe an edit, pass - to paste JSON or specify an edit file".into());
                }
                ("apply", [] | [_]) => Change::Apply(Edit::from_reader(io::stdin().lock())?),
                ("undo", []) => Change::Undo,
                ("redo", []) => Change::Redo,
                _ => return Err(USAGE.into()),
            };
            return tools.change(&src, &dst, name, revision, change, dry);
        }
        ("render", [name, preset, out, tail @ ..]) => {
            let (export, span) = render_options(preset, tail)?;
            let project = Project::load(&dst, name)?;
            return dst.create(out, |f| tools.render(&project, &src, f, export, span));
        }
        ("assemble", [name, out, parts @ ..]) => {
            let project = Project::load(&dst, name)?;
            return dst.create(out, |f| tools.assemble(&project, &src, &dst, f, parts));
        }
        ("doctor", []) => return tools.doctor(),
        ("probe", [file]) => return tools.probe(src.read_media(file)?),
        ("scan", [kind, file, start, end, step, tail @ ..]) => {
            let (track, options) = match (kind.as_str(), tail) {
                ("video", options) => (Track::Video, options),
                ("audio", [db, options @ ..]) => (
                    Track::Audio {
                        silence_db: db.parse()?,
                    },
                    options,
                ),
                _ => return Err(USAGE.into()),
            };
            let cache = options.last().is_some_and(|s| s == "--cache");
            let page = match &options[..options.len() - usize::from(cache)] {
                [] => None,
                [flag, offset, size] if flag == "--page" => Some([offset.parse()?, size.parse()?]),
                _ => return Err(USAGE.into()),
            };
            return tools.scan(
                src.read_media(file)?,
                track,
                scan_range(start, end, step)?,
                page,
                cache.then_some(&dst),
            );
        }
        ("sheet", [file, start, end, step, out]) => {
            let range = scan_range(start, end, step)?;
            return dst.create(out, |output| {
                tools.sheet(src.read_media(file)?, range, output)
            });
        }
        ("levels", [file, level, gap]) => {
            return tools.levels(src.read_media(file)?, level.parse()?, gap.parse()?);
        }
        ("check", [file]) => return tools.check(src.read_media(file)?),
        ("trace", [name, frame]) => {
            return tools.trace(&Project::load(&dst, name)?, &src, frame.parse()?);
        }
        ("verify", [name, file, flags @ ..]) => {
            let mut options = clive::Verification::default();
            let mut seen = std::collections::BTreeSet::new();
            let mut rest = flags;
            while let Some(flag) = rest.first() {
                if !seen.insert(flag) {
                    return Err(format!("duplicate option {flag}").into());
                }
                rest = match rest {
                    [flag, a, b, tail @ ..] if flag == "--range" => {
                        options.range = Some([a.parse()?, b.parse()?]);
                        tail
                    }
                    [flag, value, tail @ ..] if flag == "--reference" => {
                        options.reference = Some(value);
                        tail
                    }
                    [flag, value, tail @ ..] if flag == "--from-ms" => {
                        options.from_ms = value.parse()?;
                        tail
                    }
                    _ => return Err(USAGE.into()),
                };
            }
            return tools.verify(&Project::load(&dst, name)?, &src, &dst, file, options);
        }
        ("cuts", [file, rate]) => return tools.cuts(&src, file, video_rate(rate)?),
        ("compare", [kind, reference, rate, args @ ..])
            if kind == "video" && rate.contains('/') =>
        {
            let rate = video_rate(rate)?;
            let (triples, rest) = args.as_chunks::<3>();
            if !rest.is_empty() {
                return Err(
                    "supply ID FILE OFFSET_MS per source and --range FIRST END per interval".into(),
                );
            }
            let mut sources = BTreeMap::new();
            let mut ranges = Vec::new();
            for [id, file, offset] in triples {
                if id == "--range" {
                    let index = |value: &str| {
                        value
                            .parse::<u64>()
                            .map_err(|_| "use nonnegative frame numbers for --range")
                    };
                    ranges.push([index(file)?, index(offset)?]);
                } else {
                    let offset = offset.parse().map_err(|_| {
                        format!("use an integer offset in milliseconds for source {id}")
                    })?;
                    if sources
                        .insert(id.as_str(), (file.as_str(), offset))
                        .is_some()
                    {
                        return Err(format!("duplicate source {id}").into());
                    }
                }
            }
            return tools.compare_video(&src, reference, rate, &sources, &ranges);
        }
        ("sync", [name, file]) => {
            return tools.sync(&Project::load(&dst, name)?, &src, dst.read(file)?);
        }
        ("align", [a, b, at @ ..]) if at.len() <= 1 => {
            return tools.align(
                src.read_media(a)?,
                src.read_media(b)?,
                at.first().map(|v| v.parse()).transpose()?,
            );
        }
        ("compare", [a, b, radius, center @ ..]) if center.len() <= 1 => {
            let reference = match src.read_media(a) {
                Err(e) if a == "video" => return Err(format!(
                    "cannot open audio reference video: {e}. For pictures use compare video REFERENCE NUM/DEN ID FILE OFFSET_MS"
                ).into()),
                file => file?,
            };
            let center = center.first().map_or(Ok(0), |v| v.parse())?;
            let other = match src.read_media(b) {
                Err(_) if b == "--windows" => return Err(USAGE.into()),
                file => file?,
            };
            return tools.compare(reference, other, radius.parse()?, center);
        }
        ("compare", [reference, flag, start, end, step, radius, pairs @ ..])
            if flag == "--windows" =>
        {
            let (pairs, tail) = pairs.as_chunks::<2>();
            if !tail.is_empty() {
                return Err(USAGE.into());
            }
            let sources = pairs
                .iter()
                .map(|[name, center]| -> Result<_> { Ok((name.as_str(), center.parse()?)) })
                .collect::<Result<Vec<_>>>()?;
            return tools.compare_windows(
                &src,
                reference,
                &sources,
                scan_range(start, end, step)?,
                radius.parse()?,
            );
        }
        ("frame", [file, start, width, out]) => dst.create(out, |o| {
            tools.frame(src.read_media(file)?, start.parse()?, width.parse()?, o)
        })?,
        ("transcribe", [file, start, duration, out]) => dst.create(out, |o| {
            tools.transcribe(src.read_media(file)?, start.parse()?, duration.parse()?, o)
        })?,
        _ => return Err(USAGE.into()),
    }
    Ok(json!({"created":rest.last()}))
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match execute(&args) {
        Ok(value) => match writeln!(io::stdout().lock(), "{value}") {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(e) => {
            let op = match args.as_slice() {
                [cmd] if cmd == "doctor" => "doctor",
                [_, _, cmd, ..] => cmd.as_str(),
                _ => "usage",
            };
            let current = e.downcast_ref::<clive::RevisionConflict>().map(|c| c.0);
            let (code, next) = match op {
                _ if current.is_some() => (
                    "revision_conflict",
                    "Run show and reconcile your edit with the current revision.",
                ),
                "apply" | "undo" | "redo" | "upgrade" => (
                    "edit_failed",
                    "Check the edit and current revision with show.",
                ),
                "assemble" => (
                    "assembly_failed",
                    "Check the reported error, mix settings, original audio and ordered cpu-fallback ranges for this revision.",
                ),
                "render" => (
                    "render_failed",
                    "Check the reported error, mix settings, input coverage and output filename.",
                ),
                "doctor" => (
                    "bundle_failed",
                    "Build the local bundle with scripts/build-media.",
                ),
                "show" => (
                    "project_failed",
                    "Check the work directory, project name and version.",
                ),
                _ => (
                    "inspection_failed",
                    "Check --help, the input file and workspace permissions.",
                ),
            };
            eprintln!(
                "{}",
                json!({"error":e.to_string(),"operation":op,"code":code,"next":next,"current_revision":current,"retryable":current.is_some()})
            );
            ExitCode::FAILURE
        }
    }
}
