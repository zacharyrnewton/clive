use super::*;
use std::{
    fs,
    os::unix::fs::symlink,
    sync::atomic::{AtomicU64, Ordering},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let path = env::temp_dir().join(format!(
            "clive-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn workspaces_pin_directories_reject_links_and_publish_only_complete_new_files() -> Result<()> {
    let temp = Scratch::new();
    let path = temp.0.join("media");
    fs::create_dir(&path)?;
    let dir = Directory::open(&path)?;
    fs::write(path.join("original"), b"camera")?;
    symlink("original", path.join("alias"))?;
    for name in [
        "alias",
        "../original",
        "/etc/passwd",
        "sub/item",
        ".",
        "original/..",
    ] {
        assert!(dir.read(name).is_err());
        assert!(dir.create(name, |_| Ok(())).is_err());
    }
    assert!(dir.create("original", |_| Ok(())).is_err());
    let failed: Result<()> = dir.create("film", |mut f| {
        f.write_all(b"partial")?;
        Err("cancelled".into())
    });
    assert!(failed.is_err());
    assert_eq!(fs::read_dir(&path)?.count(), 2);
    fs::rename(&path, temp.0.join("moved"))?;
    fs::create_dir(&path)?;
    dir.create("film", |_| Ok(()))?;
    assert!(!path.join("film").exists());
    assert_eq!(fs::read(temp.0.join("moved/original"))?, b"camera");
    Ok(())
}

#[test]
fn only_media_reads_can_descend_through_visible_directories() -> Result<()> {
    let temp = Scratch::new();
    let root = temp.0.join("media");
    let take = root.join("Day 1/cam");
    fs::create_dir_all(&take)?;
    fs::write(take.join("clip"), b"frame")?;
    fs::write(take.join(".hidden"), b"private")?;
    fs::create_dir(root.join(".hidden"))?;
    fs::write(root.join(".hidden/clip"), b"private")?;
    let outside = temp.0.join("clip");
    fs::write(&outside, b"outside")?;
    symlink(&temp.0, root.join("Day 1/link"))?;
    symlink(take.join("clip"), take.join("alias"))?;
    let dir = Directory::open(&root)?;
    let path = "Day 1/cam/clip";
    assert!(dir.read(path).is_err());
    assert!(dir.create("Day 1/out", |_| Ok(())).is_err());
    for invalid in [
        "",
        outside.to_str().unwrap(),
        "Day 1/../../clip",
        "Day 1//cam/clip",
        "Day 1/./cam/clip",
        "Day 1/cam/../cam/clip",
        "Day 1/cam/clip/",
        "Day 1/cam/clip\0",
        ".hidden/clip",
        "Day 1/cam/.hidden",
        "Day 1/link/clip",
        "Day 1/cam/alias",
        "Day 1/cam",
    ] {
        assert!(dir.read_media(invalid).is_err(), "{invalid:?}");
    }
    fs::rename(root, temp.0.join("moved"))?;
    assert_eq!(std::io::read_to_string(dir.read_media(path)?)?, "frame");
    Ok(())
}

fn edit() -> Edit {
    serde_json::from_value(json!({
        "size":[640,360],"rate":[30000,1001],"start_ms":1001,"end_ms":7007,
        "omit_ms":[[3003,4004]],"fade_ms":25,
        "sources":{"a":{"file":"a.webm","gain_db":0},"b":{"file":"b.webm","gain_db":0,"offset_ms":200},
                   "title":{"file":"title.png","still":true}},
        "shots":[{"label":"intro","at_ms":1001,"angle":"title"},{"label":"answer","at_ms":1335,"angle":"a"},
                 {"label":"answer","at_ms":2002,"angle":"b"},{"at_ms":4004,"angle":"a","right":"b"}]
    })).unwrap()
}

#[test]
fn edit_inputs_accept_one_bounded_json_document() -> Result<()> {
    use std::io::{self, Read};

    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    let data = serde_json::to_vec(&edit())?;
    fs::write(temp.0.join("input.json"), &data)?;
    assert_eq!(Edit::load(&dir, "input.json")?, edit());
    assert!(Edit::from_reader(data.as_slice().chain(&b"{}"[..])).is_err());
    let padded = data
        .as_slice()
        .chain(io::repeat(b' ').take(16 * 1024 * 1024));
    assert!(
        Edit::from_reader(padded)
            .unwrap_err()
            .to_string()
            .contains("16 MiB")
    );
    Ok(())
}

#[test]
fn fractional_clocks_round_absolute_endpoints_without_drift() -> Result<()> {
    let mut e = edit();
    e.end_ms = e.start_ms + 7_200_000;
    let frames = e.frames()?;
    assert_eq!(frames, 215_784 - 30);
    assert_eq!(e.samples(frames), 345_599_654 - 48_048);
    for frame in [600, 26_973, 30_000, frames] {
        let (millis, trim) = render::camera_seek(frame, e.rate);
        assert!((1..60).contains(&trim));
        assert_eq!(millis * 30, (frame - trim) * 1001);
    }
    e.end_ms = e.start_ms + 133;
    e.shots.truncate(1);
    e.omit_ms = vec![[e.start_ms + 67, e.start_ms + 100]];
    assert_eq!(e.frames()?, 3);
    assert_eq!(e.audio_spans(), [[0, 3203], [4804, 6406]]);
    Ok(())
}

#[test]
fn moving_clips_carries_connections_on_the_rounded_output_clock() -> Result<()> {
    let mut e = edit();
    e.storyline = Some(serde_json::from_value(json!([
        {"id":"quote","range":[51,58]},
        {"id":"card","source":"title","range":[0,11],"sounds":[
            {"source":"a","at_sample":7,"samples":[12000,30000],"gain_db":-6}
        ]},
        {"id":"body","range":[0,150],"crossfade":2,
         "b_roll":[{"source":"b","at_frame":4,"frames":[8,18]}]}
    ]))?);
    let plan = e.assembly()?.unwrap();
    assert_eq!(e.layout()?[2]["range"], json!([16, 166]));
    assert_eq!(plan.samples, 265866);
    assert_eq!(plan.audio[1].at, 11218);
    assert_eq!(plan.picture[3].at, 20);
    e.storyline.as_mut().unwrap().swap(0, 1);
    let plan = e.assembly()?.unwrap();
    assert_eq!(plan.audio[0].at, 7);
    assert_eq!(
        (plan.audio[1].fade_out, plan.audio[2].fade_in),
        (3203, 3203)
    );
    assert_eq!(e.layout()?[2]["samples"], json!([25626, 265866]));
    for (path, invalid, reason) in [
        ("/1/id", json!("body"), "unique"),
        ("/1/range/1", json!(151), "range"),
        ("/2/crossfade", json!(u64::MAX), "crossfade"),
        ("/2/b_roll/0/at_frame", json!(141), "visible"),
        ("/0/sounds/0/at_sample", json!(u64::MAX), "anchor"),
        ("/0/sounds/0/samples/1", json!(300000), "past the end"),
        ("/0/sounds/0/source", json!("missing"), "unknown"),
    ] {
        let mut value = serde_json::to_value(&e.storyline)?;
        *value.pointer_mut(path).unwrap() = invalid;
        let bad = Edit {
            storyline: Some(serde_json::from_value(value)?),
            ..e.clone()
        };
        let error = bad.frames().unwrap_err();
        assert!(error.to_string().contains(reason), "{path}: {error}");
    }
    Ok(())
}

#[test]
fn independent_clips_route_their_own_audio() -> Result<()> {
    let mut e: Edit = serde_json::from_value(json!({
        "audio":{}, "sources":{"theme":{"file":"theme.wav"}},
        "storyline":[
            {"id":"start","source":"theme","range":[0,240000],"gain_db":0},
            {"id":"end","source":"theme","range":[480000,720000],"gain_db":-3,"crossfade":48000}
        ]
    }))?;
    assert_eq!(e.sample_count()?, 432000);
    let rejects = |e: &Edit, reason: &str| {
        let error = e.frames().unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    };
    e.sources.get_mut("theme").unwrap().gain_db = Some(0.);
    rejects(&e, "set gain_db on clips");
    e.sources.get_mut("theme").unwrap().gain_db = None;
    e.storyline.as_mut().unwrap()[0].gain_db = None;
    rejects(&e, "enable audio for clip start");
    let mut program = edit();
    program.storyline = Some(serde_json::from_value(json!([
        {"id":"intro","range":[0,30],"gain_db":0}
    ]))?);
    rejects(&program, "use microphone gains");
    program.storyline.as_mut().unwrap()[0].source = Some("title".into());
    rejects(&program, "still title has no sound");
    Ok(())
}

#[test]
fn invalid_edits_fail_before_decode() {
    for (field, bad, reason) in [
        ("rate", json!([0, 0]), "fps"),
        ("end_ms", json!(u64::MAX), "source range"),
        ("master_db", json!(100), "master"),
        ("master_limiter", json!({"ceiling_db":-25}), "ceiling"),
        ("master_limiter", json!({"ceiling_db":0.1}), "ceiling"),
        ("max_true_peak_db", json!(1), "dBTP"),
        ("omit_ms", json!([[1234, 1235]]), "one frame"),
        ("omit_ms", json!([[2100, 3000], [2500, 3900]]), "one frame"),
        ("omit_ms", json!([[1800, 2200]]), "move shots"),
        ("omit_ms", json!([[2500, u64::MAX]]), "interior"),
        ("size", json!([642, 360]), "width"),
        ("size", json!([640, 359]), "height"),
    ] {
        let mut val = serde_json::to_value(edit()).unwrap();
        val[field] = bad;
        let error = serde_json::from_value::<Edit>(val)
            .unwrap()
            .frames()
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{field}: {error}");
    }
    let mut e = edit();
    e.shots[0].id = Some("intro".into());
    assert!(e.frames().unwrap_err().to_string().contains("label"));
    e.shots[0].id = Some("shot-1".into());
    e.shots[1].id = e.shots[0].id.clone();
    assert!(
        e.frames()
            .unwrap_err()
            .to_string()
            .contains("duplicate shot ID")
    );
    e.shots[1].id = None;
    e.shots[1].at_ms = 1007;
    assert!(e.frames().unwrap_err().to_string().contains("collapsed"));
}

#[test]
fn legacy_names_become_labels_across_history_without_an_edit() -> Result<()> {
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    let name = "old.clive";
    let snapshot = |names: [&str; 4]| {
        let mut e = edit();
        for (shot, name) in e.shots.iter_mut().zip(names) {
            shot.id = Some(name.into());
            shot.label = None;
        }
        json!({"edit":e, "sha256":{"a":"a","b":"b","title":"title"}})
    };
    let legacy = json!({
        "version":1, "revision":4,
        "current":snapshot(["intro","a","b","end"]),
        "undo":[snapshot(["intro","b","early","end"])],
        "redo":[snapshot(["intro","late","a","end"])]
    });
    let path = temp.0.join(name);
    let original = serde_json::to_vec(&legacy)?;
    fs::write(&path, &original)?;
    let loaded = Project::load(&dir, name)?;
    assert!(
        Project::upgrade(&dir, name, 3)
            .unwrap_err()
            .is::<RevisionConflict>()
    );
    assert_eq!(fs::read(&path)?, original);
    assert!(Project::upgrade(&dir, name, 4)?);
    assert!(!Project::upgrade(&dir, name, 4)?);
    assert_eq!(Project::load(&dir, name)?.edit(), loaded.edit());
    let saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(saved["revision"], 4);
    assert_eq!(saved["last_shot_id"], 6);
    let shots = &saved["current"]["edit"]["shots"];
    assert_eq!(shots[1]["label"], "a");
    assert_eq!(shots[1]["id"], saved["redo"][0]["edit"]["shots"][2]["id"]);
    assert_eq!(shots[2]["id"], saved["undo"][0]["edit"]["shots"][1]["id"]);
    Ok(())
}

impl Media {
    fn fixture(&self, output: File, luma: u8, hz: u32, transfer: &str, sar: u32) -> Result<()> {
        let mut process = self
            .tool("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pixel_format",
                "yuv420p",
                "-video_size",
                "640x360",
                "-framerate",
                "30000/1001",
                "-color_trc",
                transfer,
                "-i",
                "pipe:0",
                "-f",
                "lavfi",
                "-i",
                &format!("sine=f={hz}:r=48000:d=8.008"),
                "-af",
                "volume=0:enable='between(t,4.4,4.8)',volume=4:enable='between(t,2.28,2.32)'",
                "-vf",
                &format!("scale=1280:720:flags=neighbor,setsar={sar}"),
                "-c:v",
                "libvpx-vp9",
                "-threads",
                "4",
                "-deadline",
                "realtime",
                "-cpu-used",
                "7",
                "-c:a",
                "libopus",
                "-f",
                "webm",
                "fd:",
            ])
            .stdin(Stdio::piped())
            .stdout(output)
            .spawn()?;
        let mut pipe = process.stdin.take().unwrap();
        let mut pixels = vec![128; 640 * 360 * 3 / 2];
        pixels[640 * 360..640 * 360 * 5 / 4].fill(90);
        pixels[640 * 360 * 5 / 4..].fill(200);
        for i in 0..240 {
            pixels[..640 * 360].fill(luma);
            let x = 160 + (16 * i) % 240;
            for y in 140..220 {
                pixels[640 * y + x..640 * y + x + 80].fill(128);
            }
            pipe.write_all(&pixels)?;
        }
        drop(pipe);
        assert!(process.wait()?.success());
        Ok(())
    }

    fn strip(&self, file: File) -> Result<Vec<u8>> {
        run(self.decode(file, 0).args([
            "-an",
            "-vf",
            "crop=640:4:0:180",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "pipe:1",
        ]))
    }
}

#[test]
fn export_controls_and_missing_codecs_are_specific_to_the_preset() -> Result<()> {
    assert!(Preset::Wav.configure(None, Some(96)).is_err());
    assert!(Preset::M4a.configure(Some(25), None).is_err());
    assert!(Preset::Mp4.configure(Some(64), None).is_err());
    assert!(Preset::Preview.configure(None, Some(193)).is_err());
    let mut caps = Capabilities {
        mic_gate: false,
        input_codecs: ["vp9".into(), "opus".into(), "rawvideo".into()].into(),
        input_formats: ["rawvideo".into()].into(),
        bitstream_filters: ["vp9_superframe".into()].into(),
        encoders: ["libvpx-vp9".into(), "libopus".into(), "rawvideo".into()].into(),
        muxers: ["webm".into(), "mp4".into(), "rawvideo".into()].into(),
    };
    caps.require(Preset::CpuFallback, false)?;
    for preset in [Preset::Mp4, Preset::M4a] {
        assert!(
            caps.require(preset, false)
                .unwrap_err()
                .to_string()
                .contains("aac encoder")
        );
    }
    caps.encoders.insert("aac".into());
    caps.input_codecs.insert("aac".into());
    caps.muxers.remove("mp4");
    assert!(
        caps.require(Preset::M4a, false)
            .unwrap_err()
            .to_string()
            .contains("mp4 muxer")
    );
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn assembled_picture_switches_at_output_frames_and_preserves_dialogue() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("a.webm", |out| media.fixture(out, 50, 440, "bt709", 1))?;
    dir.create("b.webm", |out| media.fixture(out, 210, 880, "bt709", 1))?;
    dir.create("title.png", |out| {
        media.frame(dir.read("a.webm")?, 0, 640, out)
    })?;
    let name = "show.clive";
    let mut e = edit();
    e.fade_ms = 0;
    e.shots.push(serde_json::from_value(
        json!({"at_ms":4104,"angle":"b","right":"a"}),
    )?);
    e.shots
        .push(serde_json::from_value(json!({"at_ms":4204,"angle":"b"}))?);
    e.storyline = Some(serde_json::from_value(json!([
        {"id":"tease","range":[58,69]},
        {"id":"card","source":"title","range":[0,5]},
        {"id":"repeat","range":[58,69],"b_roll":[{"source":"b","at_frame":3,"frames":[2,5]}]}
    ]))?);
    let apply = |e, rev, dry| media.change(&dir, &dir, name, rev, Change::Apply(e), dry);
    let saved = apply(e, 0, false)?;
    let project = Project::load(&dir, name)?;
    let mut reorder = project.edit().clone();
    let clips = reorder.storyline.as_mut().unwrap();
    clips.remove(0);
    let proposed = apply(reorder.clone(), 1, true)?;
    assert_eq!(proposed["previous_layout"], saved["layout"]);
    assert_eq!(proposed["layout"][1]["range"], json!([5, 16]));
    reorder.storyline.as_mut().unwrap()[1].b_roll[0].frames = [239, 242];
    assert!(
        apply(reorder, 1, true)
            .unwrap_err()
            .to_string()
            .contains("video for b ends")
    );
    for (file, preset, span) in [
        ("all.webm", Preset::CpuFallback, None),
        ("part.webm", Preset::Preview, Some([10, 24])),
    ] {
        let report = dir.create(file, |out| media.render(&project, &dir, out, preset, span))?;
        let [first, end] = span.unwrap_or([0, 27]);
        assert_eq!(
            report["samples"],
            project.edit().samples(end) - project.edit().samples(first)
        );
        let verified = media.verify(
            &project,
            &dir,
            &dir,
            file,
            Verification {
                range: span,
                ..Default::default()
            },
        )?;
        assert_eq!(
            verified["against_project"]["audio"]["confidence"],
            "uncertain"
        );
        assert_eq!(verified["observed"]["frames"], end - first);
        assert_eq!(verified["against_project"]["findings"], json!({}));
        assert_eq!(verified["against_project"]["status"], "inconclusive");
        let strip = media.strip(dir.read(file)?)?;
        let frames = strip.as_chunks::<{ 640 * 4 * 3 / 2 }>().0;
        assert_eq!(frames.len() as u64, end - first);
        for (i, f) in frames.iter().enumerate() {
            let at = first + i as u64;
            let expected = match at {
                0..=1 | 8..=10 | 16..=17 | 19..=21 | 24..=26 => (true, true),
                5..=7 | 22..=23 => (true, false),
                11..16 => (false, false),
                _ => (false, true),
            };
            assert_eq!((f[0] > 170, f[639] > 170), expected, "{file} frame {at}");
        }
    }
    let split = media.trace(&project, &dir, 2)?;
    assert_eq!(split["layers"][0]["target_ms"], 4004.);
    assert_eq!(split["layers"][0]["source"], "a");
    assert_eq!(split["layers"][1]["source"], "b");
    assert_eq!(
        media.trace(&project, &dir, 11)?["layers"][0]["rule"],
        "still"
    );
    let b_roll = media.trace(&project, &dir, 19)?;
    assert_eq!(b_roll["program"], false);
    assert_eq!(b_roll["layers"][0]["source"], "b");
    assert_eq!(b_roll["layers"][0]["frame_from_decoder_start"], 2);
    assert!(media.trace(&project, &dir, 27).is_err());
    let raw = run(media
        .decode(dir.read("all.webm")?, 0)
        .args(["-an", "-f", "rawvideo", "pipe:1"]))?;
    dir.create("faults.webm", |out| {
        let mut encoder = media
            .tool("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "rawvideo",
                "-pixel_format",
                "yuv420p",
                "-video_size",
                "640x360",
                "-framerate",
                "30000/1001",
                "-colorspace",
                "bt709",
                "-i",
                "pipe:0",
                "-vf",
                "setpts='PTS+gte(N,18)'",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libvpx-vp9",
                "-f",
                "webm",
                "fd:",
            ])
            .stdout(out)
            .stdin(Stdio::piped())
            .spawn()?;
        let mut pipe = encoder.stdin.take().unwrap();
        let frames = raw.as_chunks::<{ 640 * 360 * 3 / 2 }>().0;
        for i in 0..26 {
            let source = match i {
                2 => 1,
                7 => 8,
                12..=14 => 0,
                18.. => i + 1,
                _ => i,
            };
            pipe.write_all(&frames[source])?;
        }
        drop(pipe);
        assert!(encoder.wait()?.success());
        Ok(())
    })?;
    let faults = media.verify(
        &project,
        &dir,
        &dir,
        "faults.webm",
        Verification {
            reference: Some("all.webm"),
            ..Default::default()
        },
    )?;
    assert_eq!(
        faults["observed"]["timing"]["discontinuity"]["examples"][0]["frame"], 18,
        "{faults}"
    );
    for basis in ["against_project", "against_reference"] {
        let evidence = &faults[basis];
        assert_eq!(evidence["status"], "differences");
        assert_eq!(evidence["frame_delta"], -1);
        assert_eq!(evidence["compared_frames"], 26);
        assert_eq!(
            evidence["findings"]["picture_or_camera_mismatch"]["count"], 5,
            "{faults}"
        );
        assert_eq!(evidence["audio"]["confidence"], "unavailable");
        for (kind, frame) in [
            ("possible_duplicate", 2),
            ("missing_cut", 2),
            ("unexpected_cut", 3),
            ("possible_missing_frame", 7),
            ("picture_or_camera_mismatch", 2),
        ] {
            assert_eq!(
                evidence["findings"][kind]["examples"][0]["frame"], frame,
                "{faults}"
            );
        }
    }
    dir.create("mix.wav", |out| {
        media.render(&project, &dir, out, Preset::Wav, None)
    })?;
    let mix = run(media
        .decode(dir.read("mix.wav")?, 0)
        .args(["-f", "f32le", "pipe:1"]))?;
    let bytes = |frame| project.edit().samples(frame) as usize * 4;
    assert!(mix[bytes(11)..bytes(16)].iter().all(|&b| b == 0));
    let dialogue = &mix[bytes(3)..bytes(6)];
    assert!(dialogue.iter().any(|&b| b != 0));
    assert!(dialogue == &mix[bytes(16) + bytes(3)..bytes(16) + bytes(6)]);
    let independent = serde_json::from_value(json!({
        "size":[640,360], "rate":[30000,1001], "sources":{"cam":{"file":"a.webm"}},
        "storyline":[{"id":"solo","source":"cam","range":[1,17],"gain_db":-6}]
    }))?;
    apply(independent, 1, false)?;
    let solo = Project::load(&dir, name)?;
    let report = dir.create("solo.webm", |out| {
        media.render(&solo, &dir, out, Preset::Preview, None)
    })?;
    assert_eq!(report["samples"], 25626);
    let wave = media.waveform(dir.read("solo.webm")?)?;
    let peak = wave.iter().map(|s| s.abs()).fold(0., f32::max);
    assert!((0.05..0.08).contains(&peak), "independent clip peak {peak}");
    Ok(())
}

#[test]
fn microphone_override_is_absolute_and_requires_valid_picture_and_audio_starts() -> Result<()> {
    let mut e = edit();
    let start = e.start_sample() as i64;
    assert_eq!(e.sources["b"].first_sample(&e), start + 9600);
    for (offset, expected) in [(0, start), (-25, start - 1200)] {
        e.sources.get_mut("b").unwrap().audio_offset_ms = Some(offset);
        let saved: Edit = serde_json::from_value(serde_json::to_value(&e)?)?;
        saved.frames()?;
        assert_eq!(saved.sources["b"].first_sample(&saved), expected);
    }
    for (picture, audio) in [(-1002, 0), (0, -1002), (0, i64::MIN), (0, 86_400_001)] {
        let s = e.sources.get_mut("b").unwrap();
        s.offset_ms = picture;
        s.audio_offset_ms = Some(audio);
        assert!(e.frames().is_err());
    }
    let mut audio = dialogue();
    audio.sources.get_mut("a").unwrap().audio_offset_ms = Some(0);
    assert!(audio.frames().is_err());
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn numbered_frames_and_sample_markers_keep_their_phase_across_seeks_and_cuts() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("camera.mp4", |out| {
        let mut process = media
            .tool("ffmpeg")
            .args(["-v", "error", "-f", "rawvideo", "-pixel_format", "yuv420p"])
            .args(["-video_size", "64x64", "-framerate", "30", "-i", "pipe:0"])
            .args([
                "-f",
                "lavfi",
                "-itsoffset",
                "0.013",
                "-i",
                "sine=r=48000:d=6",
            ])
            .args(["-af", "aeval='if(eq(mod(n,48000),2016),0.3,0)'"])
            .args([
                "-vf",
                "setpts='N+1+3*gte(N,60)'",
                "-fps_mode",
                "passthrough",
            ])
            .args(["-movie_timescale", "3000", "-video_track_timescale", "30"])
            .args(["-c:v", "libvpx-vp9", "-g", "1", "-deadline", "realtime"])
            .args(["-c:a", "pcm_s24le", "-f", "mp4", "fd:"])
            .stdin(Stdio::piped())
            .stdout(out)
            .spawn()?;
        let mut pipe = process.stdin.take().unwrap();
        let mut pixels = [128u8; 6144];
        for number in 0..180 {
            for (x, y) in pixels[..4096].iter_mut().enumerate() {
                *y = if number & (1 << (x % 64 / 8)) == 0 {
                    32
                } else {
                    200
                };
            }
            pipe.write_all(&pixels)?;
        }
        drop(pipe);
        assert!(process.wait()?.success());
        Ok(())
    })?;
    let edit: Edit = serde_json::from_value(json!({
        "size":[64,64],"rate":[30000,1001],"end_ms":5005,
        "sources":{"cam":{"file":"camera.mp4","gain_db":0,"offset_ms":66,"audio_offset_ms":41}},
        "shots":[{"at_ms":0,"angle":"cam"}],"omit_ms":[[1001,1502]]
    }))?;
    let apply = |e, dry| media.change(&dir, &dir, "edit.clive", 0, Change::Apply(e), dry);
    for (picture, audio, kind) in [(66, 1200, "audio"), (1200, 41, "video")] {
        let mut invalid = edit.clone();
        let cam = invalid.sources.get_mut("cam").unwrap();
        cam.offset_ms = picture;
        cam.audio_offset_ms = Some(audio);
        let error = apply(invalid, true).unwrap_err().to_string();
        assert!(error.contains(kind), "{error}");
    }
    apply(edit, false)?;
    let project = Project::load(&dir, "edit.clive")?;
    for (name, preset, span) in [
        ("full.webm", Preset::CpuFallback, None),
        ("slice.webm", Preset::Preview, Some([70, 120])),
    ] {
        dir.create(name, |out| media.render(&project, &dir, out, preset, span))?;
        let raw = run(media.decode(dir.read(name)?, 0).args([
            "-an",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ]))?;
        let [first, end] = span.unwrap_or([0, 135]);
        assert_eq!(raw.len() as u64, (end - first) * 6144);
        for (at, frame) in (first..end).zip(raw.as_chunks::<6144>().0) {
            let number = (0..8).fold(0, |n, bit| n | (u64::from(frame[4 + bit * 8] > 100) << bit));
            let uncut = if at < 30 { at } else { at + 15 };
            let origin_ms = 13 + 66;
            let latest_tick = (uncut * 1001 + origin_ms * 30 + 500) / 1000 - 1;
            let expected = match latest_tick {
                0..60 => latest_tick,
                60..63 => 59,
                _ => latest_tick - 3,
            };
            assert_eq!(number, expected, "{name} at frame {at}");
        }
    }
    dir.create("mix.wav", |out| {
        media.render(&project, &dir, out, Preset::Wav, None)
    })?;
    let raw = run(media
        .decode(dir.read("mix.wav")?, 0)
        .args(["-f", "f32le", "pipe:1"]))?;
    let markers: Vec<_> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(i, &s)| (f32::from_le_bytes(s).abs() > 0.1).then_some(i))
        .collect();
    assert_eq!(markers, [48, 72024, 120024, 168024, 216024]);
    let sync = media.sync(&project, &dir, dir.read("mix.wav")?)?;
    assert_eq!(sync["microphones"]["cam"][0]["lag_samples"], 0);
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn switching_to_a_held_frame_keeps_it_until_the_next_timestamp() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("main.webm", |out| media.fixture(out, 50, 440, "bt709", 1))?;
    dir.create("screen.webm", |out| {
        let status = media
            .decode(dir.read("main.webm")?, 0)
            .args([
                "-an",
                "-vf",
                "trim=end_frame=3,setpts='if(N,(N+3)/TB,0)'",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libvpx-vp9",
                "-f",
                "webm",
                "fd:",
            ])
            .stdout(out)
            .status()?;
        assert!(status.success());
        Ok(())
    })?;
    let edit = serde_json::from_value(json!({
        "size":[640,360],"rate":[30,1],"start_ms":1000,"end_ms":4500,
        "sources":{"main":{"file":"main.webm","gain_db":0},"screen":{"file":"screen.webm"}},
        "shots":[{"at_ms":1000,"angle":"screen"},{"at_ms":1500,"angle":"main"},
                 {"at_ms":3500,"angle":"screen"}]
    }))?;
    media.change(&dir, &dir, "held.clive", 0, Change::Apply(edit), false)?;
    let project = Project::load(&dir, "held.clive")?;
    for (frame, ms) in [(80, 0.), (89, 0.), (90, 4004.)] {
        let trace = media.trace(&project, &dir, frame)?;
        assert_eq!(trace["layers"][0]["source_ms"], ms);
    }
    for (name, preset, span) in [
        ("full.webm", Preset::CpuFallback, None),
        ("slice.webm", Preset::Preview, Some([80, 100])),
    ] {
        dir.create(name, |out| media.render(&project, &dir, out, preset, span))?;
        let strip = media.strip(dir.read(name)?)?;
        let frames = strip.as_chunks::<{ 640 * 4 * 3 / 2 }>().0;
        let [first, end] = span.unwrap_or([0, 105]);
        assert_eq!(frames.len() as u64, end - first);
        for at in (first..end).filter(|at| !(15..75).contains(at)) {
            let frame = &frames[(at - first) as usize];
            assert_eq!(frame[166] > 90, at < 90, "{name} frame {at}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn render_checks_only_the_angles_and_sounds_in_the_requested_window() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("main.webm", |out| media.fixture(out, 50, 440, "bt709", 1))?;
    let mut e: Edit = serde_json::from_value(json!({
        "size":[640,360],"rate":[30,1],"end_ms":2400,
        "sources":{"main":{"file":"main.webm","gain_db":0}}
    }))?;
    for i in 0..12 {
        let id = format!("cam{i}");
        fs::copy(temp.0.join("main.webm"), temp.0.join(&id))?;
        e.sources
            .insert(id.clone(), serde_json::from_value(json!({"file":id}))?);
        e.shots.push(serde_json::from_value(json!({
            "at_ms":i*200,"angle":id,"right":(i==11).then_some("main")
        }))?);
    }
    let name = "angles.clive";
    media.change(&dir, &dir, name, 0, Change::Apply(e), false)?;
    let program = Project::load(&dir, name)?;
    let mut assembled = program.edit().clone();
    let mut clips = Vec::new();
    for i in 0..500 {
        clips.push(serde_json::from_value(json!({
            "id":i.to_string(),"source":"cam0","range":[0,1],"gain_db":-3
        }))?);
    }
    clips.push(serde_json::from_value(json!({
        "id":"end","range":[0,72],"b_roll":[{"source":"cam2","at_frame":60,"frames":[0,6]}]
    }))?);
    assembled.storyline = Some(clips);
    media.change(&dir, &dir, name, 1, Change::Apply(assembled), false)?;
    let story = Project::load(&dir, name)?;
    for i in 0..11 {
        if i != 2 {
            fs::remove_file(temp.0.join(format!("cam{i}")))?;
        }
    }
    let preview = |p, file, bounds| {
        dir.create(file, |out| {
            media.render(p, &dir, out, Preset::Preview, Some(bounds))
        })
    };
    let solo = preview(&program, "solo.webm", [12, 18])?;
    assert_eq!(solo["sources_used"], 2);
    assert_eq!(solo["peak_picture_inputs"], 1);
    let end = preview(&story, "split.webm", [560, 572])?;
    assert_eq!(end["frames"], 12);
    assert_eq!(end["sources_used"], 3);
    assert_eq!(end["peak_picture_inputs"], 2);
    assert_eq!(end["peak_audio_inputs"], 1);
    let error = preview(&story, "missing.webm", [559, 572]).unwrap_err();
    assert!(error.to_string().contains("cam9"), "{error}");
    assert!(!dir.exists("missing.webm")?);
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn multicam_render_and_preview() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    let mut cut = edit();
    for (id, luma, hz) in [("a", 50, 440), ("b", 210, 880)] {
        let path = format!("cameras/{id}/take.webm");
        fs::create_dir_all(temp.0.join("cameras").join(id))?;
        media.fixture(File::create(temp.0.join(&path))?, luma, hz, "bt709", 1)?;
        cut.sources.get_mut(id).unwrap().file = path;
    }
    dir.create("title.png", |out| {
        media.frame(dir.read_media(&cut.sources["a"].file)?, 0, 640, out)
    })?;
    let levels = media.levels(dir.read_media(&cut.sources["a"].file)?, -35., 100)?;
    assert_eq!(levels["active_ms"].as_array().unwrap().len(), 2);
    let name = "test.clive";
    let apply = |e, revision, dry| media.change(&dir, &dir, name, revision, Change::Apply(e), dry);
    let bad_name = media.change(
        &dir,
        &dir,
        "test.json",
        0,
        Change::Apply(cut.clone()),
        false,
    );
    assert!(bad_name.unwrap_err().to_string().contains(".clive"));
    assert!(!temp.0.join("test.json").exists());
    for (file, transfer, sar, reason) in [
        ("hdr.webm", "arib-std-b67", 1, "SDR"),
        ("wide.webm", "bt709", 2, "square pixels"),
    ] {
        dir.create(file, |out| media.fixture(out, 50, 440, transfer, sar))?;
        let mut invalid = cut.clone();
        invalid.sources.get_mut("a").unwrap().file = file.into();
        let error = apply(invalid, 0, true).unwrap_err();
        assert!(error.to_string().contains(reason), "{file}: {error}");
    }
    let short = Edit {
        rate: [2, 1],
        end_ms: 7800,
        ..cut.clone()
    };
    assert!(
        apply(short, 0, true)
            .unwrap_err()
            .to_string()
            .contains("for b ends")
    );
    let mut zero = cut.clone();
    zero.start_ms = 0;
    zero.shots[0].at_ms = 0;
    apply(zero, 0, true)?;
    assert!(!temp.0.join(name).exists());
    let proposed = apply(cut.clone(), 0, true)?;
    let saved = apply(cut.clone(), 0, false)?;
    assert_eq!(saved["removed"], json!([]));
    assert_eq!(proposed["added"], saved["added"]);
    let first = Project::load(&dir, name)?.edit().clone();
    assert_eq!(first.sources, cut.sources);
    assert_eq!(first.shots[1].label, first.shots[2].label);
    assert_ne!(first.shots[1].id, first.shots[2].id);
    assert!(first.shots[3].label.is_none());
    assert!(
        apply(cut.clone(), 0, false)
            .unwrap_err()
            .is::<RevisionConflict>()
    );
    let mut next = first.clone();
    next.shots[0].id = Some("shot-999".into());
    let error = apply(next, 1, false).unwrap_err();
    assert!(error.to_string().contains("unknown shot ID"));
    let mut next = first.clone();
    next.shots[0].angle = "b".into();
    next.shots[0].label = Some("answer".into());
    next.shots[1].at_ms = 1500;
    next.shots.insert(
        2,
        Shot {
            id: None,
            label: None,
            at_ms: 1800,
            angle: "a".into(),
            right: None,
        },
    );
    apply(next, 1, false)?;
    let next = Project::load(&dir, name)?.edit().clone();
    for (before, after) in first
        .shots
        .iter()
        .zip(next.shots.iter().filter(|s| s.at_ms != 1800))
    {
        assert_eq!(before.id, after.id);
    }
    assert_eq!(
        apply(cut, 1, false)
            .unwrap_err()
            .downcast_ref::<RevisionConflict>()
            .unwrap()
            .0,
        2
    );
    media.change(&dir, &dir, name, 2, Change::Undo, false)?;
    assert_eq!(Project::load(&dir, name)?.edit(), &first);
    media.change(&dir, &dir, name, 3, Change::Redo, false)?;
    assert_eq!(Project::load(&dir, name)?.edit(), &next);
    media.change(&dir, &dir, name, 4, Change::Undo, false)?;
    let error = apply(next.clone(), 5, false).unwrap_err();
    assert!(error.to_string().contains("unknown shot ID"));
    let mut branch = first.clone();
    branch.shots[0].id = None;
    apply(branch, 5, false)?;
    assert!(
        media
            .change(&dir, &dir, name, 6, Change::Redo, false)
            .is_err()
    );
    let project = Project::load(&dir, name)?;
    assert_ne!(project.edit().shots[0].id, next.shots[2].id);
    let mut damaged = serde_json::to_value(&project)?;
    damaged["undo"][0]["sha256"]["extra"] = json!("stale");
    let copy = "damaged.clive";
    dir.create(copy, |out| Ok(serde_json::to_writer(out, &damaged)?))?;
    assert!(
        media
            .change(&dir, &dir, copy, 6, Change::Undo, false)
            .is_err()
    );
    assert_eq!(Project::load(&dir, copy)?.revision, 6);
    for (file, preset, span) in [
        ("full.webm", Preset::CpuFallback, None),
        ("part.webm", Preset::Preview, Some([20, 85])),
        ("seek.webm", Preset::Preview, Some([60, 77])),
    ] {
        let report = dir.create(file, |out| media.render(&project, &dir, out, preset, span))?;
        let picture = &media.probe(dir.read(file)?)?["streams"][0];
        for tag in ["color_space", "color_primaries", "color_transfer"] {
            assert_eq!(picture[tag], "bt709", "{tag} in {file}");
        }
        let [first, end] = span.unwrap_or([0, 150]);
        let video = media.strip(dir.read(file)?)?;
        const STRIP: usize = 640 * 4 * 3 / 2;
        assert_eq!(video.len() as u64, (end - first) * STRIP as u64);
        for (i, frame) in video.as_chunks::<STRIP>().0.iter().enumerate() {
            let index = first + i as u64;
            if index == 0 {
                assert!(frame[..640 * 4].iter().all(|&x| x < 20));
                continue;
            }
            if index >= 10 {
                let (u, v) = (frame[640 * 4], frame[640 * 5]);
                assert!(
                    u.abs_diff(90) <= 3 && v.abs_diff(200) <= 3,
                    "frame {index} chroma {u} {v}"
                );
            }
            assert_eq!(
                (
                    frame[if index < 60 { 0 } else { 319 }] > 170,
                    frame[639] > 170
                ),
                match index {
                    0..30 => (false, false),
                    30..60 => (true, true),
                    _ => (false, true),
                },
                "frame {index}"
            );
            let marker = frame[..640]
                .iter()
                .position(|y| (95..=165).contains(y))
                .unwrap();
            let expected = if index < 10 {
                160
            } else if index < 60 {
                let offset = if index >= 30 { 6 } else { 0 };
                160 + 16 * (index + 30 + offset) % 240
            } else {
                16 * (index + 60) % 240
            };
            assert_eq!(marker as u64, expected, "source time at frame {index}");
        }
        let audio = media.waveform(dir.read(file)?)?;
        assert!((audio.len() as i64 - ((end - first) * 8008 / 30) as i64).abs() <= 1);
        for (i, window) in audio.as_chunks::<800>().0.iter().enumerate() {
            let output_ms = first * 1001 / 30 + i as u64 * 100;
            let recording_ms = output_ms + 1001 + if output_ms >= 2002 { 1001 } else { 0 };
            for (hz, offset_ms) in [(440., 0), (880., 200)] {
                let mut c = 0.;
                let mut s = 0.;
                for (i, sample) in window.iter().enumerate() {
                    let angle = std::f64::consts::TAU * hz * i as f64 / 8000.;
                    c += angle.cos() * f64::from(*sample);
                    s += angle.sin() * f64::from(*sample);
                }
                let source_ms = recording_ms + offset_ms;
                let silent = source_ms >= 4430 && source_ms + 100 <= 4800;
                if silent || source_ms + 100 <= 4400 || source_ms >= 4830 {
                    assert_eq!(c.hypot(s) > 10., !silent, "{hz} Hz at {source_ms} ms");
                }
            }
        }
        let qc = media.check(dir.read(file)?)?;
        assert_eq!(qc["frames"], report["frames"]);
        assert_eq!(qc["samples"], report["samples"]);
        assert_eq!(qc["true_peak_db"], report["true_peak_db"]);
        println!("{file} {report} {qc}");
    }
    let mp4 = |file: &str, crf| -> Result<u64> {
        let export = Preset::Mp4.configure(Some(crf), Some(128))?;
        let report = dir.create(file, |out| {
            media.render(&project, &dir, out, export, Some([7, 69]))
        })?;
        let meta = media.probe(dir.read(file)?)?;
        let streams = &meta["streams"];
        assert_eq!(streams[0]["codec_name"], "vp9");
        assert_eq!(streams[0]["avg_frame_rate"], "30000/1001");
        for tag in ["color_space", "color_primaries", "color_transfer"] {
            assert_eq!(streams[0][tag], "bt709", "{tag} in {file}");
        }
        assert_eq!(streams[1]["codec_name"], "aac");
        assert_eq!(
            streams[1]["duration_ts"],
            project.edit().samples(69) - project.edit().samples(7)
        );
        assert_eq!(media.check(dir.read(file)?)?["frames"], 62);
        assert_eq!(report["export"]["crf"], crf);
        Ok(streams[0]["bit_rate"].as_str().unwrap().parse()?)
    };
    assert!(mp4("fine.mp4", 8)? > mp4("coarse.mp4", 56)?);
    let sync = media.sync(&project, &dir, dir.read("full.webm")?)?;
    assert_eq!(sync["decoded_samples_8k"], 40040);
    for mic in ["a", "b"] {
        let cue = &sync["microphones"][mic][0];
        assert!(cue["correlation"].as_f64().unwrap() > 0.5, "{mic}: {cue}");
        assert!(cue["lag_ms"].as_f64().unwrap().abs() <= 1.5, "{mic}: {cue}");
    }
    let inputs = project.originals(&dir, false);
    inputs.open("a")?;
    let original = temp.0.join(&first.sources["a"].file);
    fs::rename(&original, temp.0.join("take.webm"))?;
    let reopened = Project::load(&dir, name)?;
    let error = dir
        .create("missing.webm", |out| {
            media.render(&reopened, &dir, out, Preset::CpuFallback, None)
        })
        .unwrap_err();
    assert!(error.to_string().contains("cameras/a/take.webm"), "{error}");
    assert!(!dir.exists("missing.webm")?);
    fs::rename(temp.0.join("take.webm"), &original)?;
    fs::copy(temp.0.join(&first.sources["b"].file), original)?;
    assert!(inputs.open("a").is_err());
    assert!(project.originals(&dir, true).open("a").is_err());
    let error = apply(reopened.edit().clone(), 6, false).unwrap_err();
    assert!(error.to_string().contains("media changed for a"), "{error}");
    Ok(())
}

fn dialogue() -> Edit {
    serde_json::from_value(json!({
        "audio":{"start_sample":17,"end_sample":384030,"omit_samples":[[168023,204028]]},
        "sources":{
            "a":{"file":"a.flac","offset_samples":123456,"gain_db":0,
                "gain_points":[{"at_sample":17,"db":-12},{"at_sample":96017,"db":-12},
                               {"at_sample":144017,"db":0}]},
            "b":{"file":"b.mp4","offset_samples":-24001,"pad_silence":true,"gain_db":0,
                "gain_points":[{"at_sample":24001,"db":-1}]}
        }
    }))
    .unwrap()
}

#[test]
fn audio_requires_one_clock_and_ordered_gain_points() -> Result<()> {
    let e = dialogue();
    assert_eq!(e.sample_count()?, 348008);
    assert_eq!(e.audio_spans(), [[0, 168006], [204011, 384013]]);
    for (path, invalid) in [
        ("/audio/omit_samples", json!([[17, 20]])),
        ("/audio/omit_samples", json!([[30, 50], [40, 70]])),
        ("/audio/end_sample", json!(u64::MAX)),
        ("/sources/a/offset_samples", json!(i64::MIN)),
        ("/sources/a/gain_points/1/at_sample", json!(17)),
        ("/sources/a/gain_points/0/db", json!(100)),
        ("/sources/b/pad_silence", json!(false)),
        ("/sources/a/gain_db", Value::Null),
    ] {
        let mut val = serde_json::to_value(&e)?;
        *val.pointer_mut(path).unwrap() = invalid;
        assert!(
            serde_json::from_value::<Edit>(val)?.frames().is_err(),
            "{path}"
        );
    }
    let mut video = edit();
    video.sources.get_mut("a").unwrap().offset_samples = 1;
    let error = video.frames().unwrap_err().to_string();
    assert!(error.contains("audio timeline"));
    assert!(
        Edit {
            audio: e.audio,
            ..edit()
        }
        .frames()
        .is_err()
    );
    Ok(())
}

#[test]
fn gate_requires_a_microphone_and_bounded_settings() -> Result<()> {
    let mut value = serde_json::to_value(edit())?;
    assert!(value["sources"]["a"].get("gate").is_none());
    value["sources"]["a"]["gate"] = json!({
        "threshold_db":-38.5, "attack_ms":10, "hold_ms":0, "release_ms":120
    });
    serde_json::from_value::<Edit>(value.clone())?.frames()?;
    for (field, invalid) in [
        ("threshold_db", json!(-101)),
        ("threshold_db", json!(1)),
        ("attack_ms", json!(0)),
        ("hold_ms", json!(u64::MAX)),
        ("release_ms", json!(0)),
    ] {
        let mut bad = value.clone();
        bad["sources"]["a"]["gate"][field] = invalid;
        assert!(
            serde_json::from_value::<Edit>(bad)?.frames().is_err(),
            "{field}"
        );
    }
    value["sources"]["a"]["gain_db"] = Value::Null;
    assert!(serde_json::from_value::<Edit>(value)?.frames().is_err());
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn gate_preserves_burst_edges_and_preview_timing_beyond_the_point_limit() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("mic.wav", |out| {
        run(media
            .tool("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=60.01",
                "-af",
                "aeval='if(lt(mod(n,24),12),-1,1)*if(lt(mod(n,4800),960),0.06,0.004)'",
                "-f",
                "wav",
                "fd:",
            ])
            .stdout(out))?;
        Ok(())
    })?;
    let name = "gate.clive";
    let render = |file, range| -> Result<Vec<f32>> {
        let project = Project::load(&dir, name)?;
        dir.create(file, |out| {
            media.render(&project, &dir, out, Preset::Wav, range)
        })?;
        let bytes = run(media
            .decode(dir.read(file)?, 0)
            .args(["-f", "f32le", "pipe:1"]))?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect())
    };
    let mut edit: Edit = serde_json::from_value(json!({
        "audio":{"end_sample":2880480}, "sources":{"a":{"file":"mic.wav","gain_db":0}}
    }))?;
    media.change(&dir, &dir, name, 0, Change::Apply(edit.clone()), false)?;
    let original = render("original.wav", None)?;
    edit.sources.get_mut("a").unwrap().gate = Some(Gate {
        threshold_db: -30.,
        attack_ms: 10,
        hold_ms: 10,
        release_ms: 20,
    });
    let mut quiet = edit.sources["a"].clone();
    quiet.gain_points.push(GainPoint {
        at_sample: 0,
        db: -12.,
    });
    edit.sources.insert("b".into(), quiet);
    media.change(&dir, &dir, name, 1, Change::Apply(edit.clone()), false)?;
    let gated = render("gated.wav", None)?;
    assert_eq!(gated.len(), 2880480);
    for start in (0..2880000).step_by(4800) {
        for (offset, gain) in [
            (0, 1.),
            (959, 1.),
            (1439, 1.),
            (1919, 0.5),
            (2399, 0.),
            (4320, 0.),
            (4560, 0.5),
        ] {
            let i = start + offset;
            assert!(original[i].abs() > 0.001);
            assert!((gated[i] - original[i] * gain).abs() < 1e-6, "sample {i}");
        }
    }
    assert_eq!(&gated[2880000..], &original[2880000..]);
    assert_eq!(
        render("edge.wav", Some([2879637, 2880480]))?,
        gated[2879637..]
    );
    media.change(&dir, &dir, name, 2, Change::Undo, false)?;
    assert_eq!(render("restored.wav", None)?, original);
    edit.audio.as_mut().unwrap().end_sample = 4800;
    media.change(&dir, &dir, name, 3, Change::Apply(edit), false)?;
    assert_eq!(render("quiet-end.wav", Some([4320, 4800]))?, vec![0.; 480]);
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn master_ceiling_controls_intersample_overshoot_without_lifting_quiet_dialogue() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("mic.wav", |out| {
        run(media
            .tool("ffmpeg")
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=r=48000:d=2",
                "-af",
                "aeval='if(lt(n,48000),val(0)*0.04,if(lt(mod(n,4),2),0.4,-0.4))'",
                "-f",
                "wav",
                "fd:",
            ])
            .stdout(out))
    })?;
    let name = "master.clive";
    let mut edit: Edit = serde_json::from_value(json!({
        "audio":{"end_sample":96000}, "master_db":12,
        "sources":{"mic":{"file":"mic.wav","gain_db":0}}
    }))?;
    let save = |e, rev| media.change(&dir, &dir, name, rev, Change::Apply(e), false);
    let render = |file: &str, range| {
        let project = Project::load(&dir, name)?;
        dir.create(file, |out| {
            media.render(&project, &dir, out, Preset::Wav, range)
        })
    };
    save(edit.clone(), 0)?;
    let legacy = render("legacy.wav", None)?;
    assert!((legacy["sample_peak_db"].as_f64().unwrap() - 20. * 0.72f64.log10()).abs() < 0.001);
    assert!(legacy["true_peak_db"].as_f64().unwrap() > 0.);

    edit.max_true_peak_db = Some(-1.);
    save(edit.clone(), 1)?;
    let error = render("over.wav", None).unwrap_err();
    assert!(error.to_string().contains("exceeds -1 dBTP"), "{error}");
    assert!(!dir.exists("over.wav")?);
    let comparison = media.verify(
        &Project::load(&dir, name)?,
        &dir,
        &dir,
        "legacy.wav",
        Verification::default(),
    )?;
    assert_eq!(comparison["against_project"]["samples_8k_delta"], 0);

    edit.master_limiter = MasterLimiter::CeilingDb(-6.);
    save(edit.clone(), 2)?;
    let safe = render("safe.wav", None)?;
    assert!((safe["sample_peak_db"].as_f64().unwrap() + 6.).abs() < 0.001);
    assert!(safe["true_peak_db"].as_f64().unwrap() < -1.);
    let quiet = Some([0, 38000]);
    let low = render("low.wav", quiet)?;
    assert!((-35.0..-25.0).contains(&low["true_peak_db"].as_f64().unwrap()));

    edit.master_limiter = MasterLimiter::Off;
    edit.max_true_peak_db = None;
    save(edit, 3)?;
    assert_eq!(render("off.wav", None)?["sample_peak_db"], 0.);
    render("bypass.wav", quiet)?;
    assert!(fs::read(temp.0.join("low.wav"))? == fs::read(temp.0.join("bypass.wav"))?);
    let tail = render("last.wav", Some([95998, 96000]))?;
    assert_eq!(tail["sample_peak_db"], 0.);
    assert!(tail["true_peak_db"].as_f64().unwrap() > 1.);
    assert_eq!(
        media.check(dir.read("last.wav")?)?["true_peak_db"],
        tail["true_peak_db"]
    );
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn audio_master_from_staggered_originals() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    let record = |name: &str, format: &[&str], samples: &[f32]| {
        dir.create(name, |out| {
            let mut process = media
                .tool("ffmpeg")
                .args([
                    "-v", "error", "-f", "f32le", "-ar", "48000", "-ac", "1", "-i", "pipe:0",
                ])
                .args(format)
                .arg("fd:")
                .stdin(Stdio::piped())
                .stdout(out)
                .spawn()?;
            let mut pipe = std::io::BufWriter::new(process.stdin.take().unwrap());
            for x in samples {
                pipe.write_all(&x.to_le_bytes())?;
            }
            pipe.flush()?;
            drop(pipe);
            assert!(process.wait()?.success());
            Ok(())
        })
    };
    let mut a = vec![0.; 123456 + 384030];
    let mut b = vec![0.; 384030 - 24001];
    let mut reference = Vec::new();
    let mut seed = 123u32;
    let mut burst = |i: usize| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let gain = (((i / 2537 * 37) ^ (i / 871)) % 23) as f32 / 23.;
        (seed as i32 as f32 / i32::MAX as f32) * gain * 0.06
    };
    let mut room = 1u32;
    let mut noise = || {
        room = room.wrapping_mul(1664525).wrapping_add(1013904223);
        (room as i32 as f32 / i32::MAX as f32) * 0.005
    };
    for i in 17..384030 {
        let left = if i < 290000 { burst(i) } else { 0. };
        let right = if i >= 144000 { burst(i + 1171) } else { 0. };
        a[i + 123456] = left + noise() + 0.15 * a[i + 123456 - 881];
        if i >= 24001 {
            b[i - 24001] = right;
        }
        if !(168023..204028).contains(&i) {
            reference.push(left + right + noise() + 0.002 * (i as f32 * 0.043).sin());
        }
    }
    record(
        "a.flac",
        &[
            "-ac",
            "2",
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-f",
            "flac",
        ],
        &a,
    )?;
    b.truncate(b.len() - 24000);
    record("b.mp4", &["-c:a", "aac", "-b:a", "192k", "-f", "mp4"], &b)?;
    record("ref.wav", &["-c:a", "pcm_s24le", "-f", "wav"], &reference)?;
    let stream = &media.probe(dir.read("a.flac")?)?["streams"][0];
    assert_eq!(stream["bits_per_raw_sample"], "24");
    assert_eq!(stream["channels"], 2);
    for (at, file, lag) in [
        (1000, "a.flac", 123473),
        (4800, "a.flac", 159478),
        (6100, "b.mp4", 12021),
    ] {
        let found = media.align(dir.read("ref.wav")?, dir.read(file)?, Some(at))?;
        println!("{file} {found}");
        assert!(found[0]["lag_samples"].as_i64().unwrap().abs_diff(lag) <= 3);
        assert_eq!(found[0]["uncertain"], false);
    }
    let name = "mix.clive";
    let save = |edit, rev| media.change(&dir, &dir, name, rev, Change::Apply(edit), false);
    let render = |file: &str, range| -> Result<Vec<u8>> {
        let project = Project::load(&dir, name)?;
        let report = dir.create(file, |out| {
            media.render(&project, &dir, out, Preset::Wav, range)
        })?;
        let qc = media.check(dir.read(file)?)?;
        println!("{file} {report} {qc}");
        assert_eq!(qc["samples"], report["samples"]);
        run(media
            .decode(dir.read(file)?, 0)
            .args(["-f", "f32le", "pipe:1"]))
    };
    let report = save(dialogue(), 0)?;
    assert_eq!(report["samples"], reference.len());
    let project = Project::load(&dir, name)?;
    let podcast = |file: &str, kbps| -> Result<u64> {
        let export = Preset::M4a.configure(None, Some(kbps))?;
        let report = dir.create(file, |out| media.render(&project, &dir, out, export, None))?;
        let meta = media.probe(dir.read(file)?)?;
        let streams = meta["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0]["codec_name"], "aac");
        assert_eq!(streams[0]["channels"], 1);
        assert_eq!(streams[0]["duration_ts"], reference.len());
        assert_eq!(report["export"]["audio_kbps"], kbps);
        assert_eq!(
            &media.check(dir.read(file)?)?["samples"],
            report.get("decoded_samples").unwrap_or(&report["samples"])
        );
        Ok(streams[0]["bit_rate"].as_str().unwrap().parse()?)
    };
    assert!(podcast("large.m4a", 160)? > 2 * podcast("small.m4a", 48)?);
    let full = render("full.wav", None)?;
    let compare = |sources: &[(&str, i64)], start_ms, end_ms| {
        media.compare_windows(
            &dir,
            "full.wav",
            sources,
            Scan {
                start_ms,
                end_ms,
                step_ms: 500,
            },
            2,
        )
    };
    let solo = compare(&[("a.flac", 2572)], 1000, 1500)?;
    let estimate = &solo["windows"][0]["sources"]["a.flac"];
    let with_makeup = -12. + 20. * 1.4_f64.log10();
    assert!(
        (estimate["gain_db"].as_f64().unwrap() - with_makeup).abs() < 1.,
        "{solo}"
    );
    let comparison = compare(&[("a.flac", 3322), ("b.mp4", 250)], 4800, 6300)?;
    let windows = &comparison["windows"];
    assert_eq!(windows[0]["start_ms"], 4800);
    assert_eq!(windows[2]["end_ms"], 6300);
    for (i, file, lag) in [(0, "a.flac", 159478), (2, "b.mp4", 12021)] {
        let estimate = &windows[i]["sources"][file];
        assert!(estimate["lag_samples"].as_i64().unwrap().abs_diff(lag) <= 3);
    }
    let stream = &media.probe(dir.read("full.wav")?)?["streams"][0];
    assert_eq!(stream["codec_name"], "pcm_s24le");
    assert_eq!(stream["sample_rate"], "48000");
    assert_eq!(stream["channels"], 1);
    assert_eq!(stream["duration_ts"], reference.len());
    assert_eq!(
        render("join.wav", Some([157003, 180008]))?,
        full[157003 * 4..180008 * 4]
    );
    let clean = media.verify(&project, &dir, &dir, "full.wav", Verification::default())?;
    assert_eq!(clean["against_project"]["status"], "consistent", "{clean}");
    let mut damaged: Vec<_> = full
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    damaged[192000..240000].fill(0.);
    damaged[144000..].rotate_right(1440);
    record("damaged.wav", &["-c:a", "pcm_s24le", "-f", "wav"], &damaged)?;
    let report = media.verify(
        &project,
        &dir,
        &dir,
        "damaged.wav",
        Verification {
            from_ms: 4200,
            ..Default::default()
        },
    )?;
    let evidence = &report["against_project"];
    assert_eq!(evidence["audio"]["drift_ms"], 30.0, "{report}");
    assert_eq!(evidence["findings"]["lag_jump"]["count"], 1);
    let silent = &evidence["findings"]["unexpected_silence"];
    assert_eq!(silent["examples"].as_array().unwrap().len(), 1);
    assert!(silent["count"].as_u64().unwrap() > 5);
    assert_eq!(silent["examples"][0]["at_ms"], 4200);
    assert!((5000..=5040).contains(&silent["examples"][0]["end_ms"].as_u64().unwrap()));
    for file in ["full.wav", "large.m4a"] {
        let sync = media.sync(&project, &dir, dir.read(file)?)?;
        for id in ["a", "b"] {
            assert!(
                sync["microphones"][id][0]["lag_samples"]
                    .as_i64()
                    .unwrap()
                    .abs()
                    <= 6,
                "{file} {sync}"
            );
        }
    }
    let mut next = project.edit().clone();
    next.sources.get_mut("a").unwrap().gain_points.clear();
    save(next, 1)?;
    let flat = render("flat.wav", None)?;
    let sample =
        |bytes: &[u8], i: usize| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap());
    for (i, db) in [(48000, -12.), (120000, -6.), (150000, 0.)] {
        let energy = |bytes: &[u8]| {
            (i - 100..i + 100)
                .map(|n| sample(bytes, n).powi(2))
                .sum::<f32>()
        };
        assert!((10. * (energy(&full) / energy(&flat)).log10() - db).abs() < 0.1);
    }
    for i in [48000, 210000, 310000] {
        let signal = |shift: isize| {
            (i..i + 8000)
                .map(|n: usize| sample(&flat, n) * reference[n.checked_add_signed(shift).unwrap()])
                .sum::<f32>()
        };
        for shift in [-1, 1] {
            assert!(signal(0) > signal(shift), "sample {i}");
        }
    }
    media.change(&dir, &dir, name, 2, Change::Undo, false)?;
    assert_eq!(render("restored.wav", None)?, full);
    let mut assembled = dialogue();
    assembled.sources.insert(
        "music".into(),
        serde_json::from_value(json!({"file":"ref.wav"}))?,
    );
    assembled.storyline = Some(serde_json::from_value(json!([
        {"id":"excerpt","range":[160000,220000],"sounds":[
            {"source":"music","at_sample":48001,"samples":[1000,49000],"gain_db":0,
             "fade_in_samples":1000,"fade_out_samples":1000,
             "gain_points":[{"at_sample":8000,"db":-12},{"at_sample":24000,"db":0}]}
        ]},
        {"id":"start","range":[0,120000],"crossfade":8000}
    ]))?);
    assert_eq!(save(assembled, 3)?["samples"], 172000);
    let story = render("story.wav", None)?;
    assert!(render("slice.wav", Some([47123, 97123]))? == story[47123 * 4..97123 * 4]);
    for i in [48201, 54000, 56001, 59000, 64001, 72001, 95751, 100000] {
        let ramp = ((i as f32 - 52000.) / 8000.).clamp(0., 1.);
        let voice =
            sample(&full, 160000 + i) * (1. - ramp) + sample(&full, i.saturating_sub(52000)) * ramp;
        let j = i - 48001;
        let duck = -12. + 12. * ((j as f32 - 8000.) / 16000.).clamp(0., 1.);
        let fade = (j.min(48000usize.saturating_sub(j)) as f32 / 1000.).min(1.);
        let music = reference[1000 + j] * 10f32.powf(duck / 20.) * fade;
        assert!(
            (sample(&story, i) - voice - music).abs() < 2e-6,
            "sample {i}"
        );
    }
    let sync = media.sync(&Project::load(&dir, name)?, &dir, dir.read("story.wav")?)?;
    for id in ["a", "music"] {
        assert!(
            sync["microphones"][id][0]["lag_samples"]
                .as_i64()
                .unwrap()
                .abs()
                <= 6,
            "{sync}"
        );
    }
    let mut layered = Project::load(&dir, name)?.edit().clone();
    layered.fade_ms = 400;
    layered.master_db = 18.;
    let clips = layered.storyline.as_mut().unwrap();
    let sound = clips[0].sounds[0].clone();
    clips[0].sounds = vec![sound; 9];
    save(layered.clone(), 4)?;
    let project = Project::load(&dir, name)?;
    let peak = dir.create("layered.wav", |out| {
        media.render(&project, &dir, out, Preset::Wav, None)
    })?;
    assert_eq!(peak["peak_audio_inputs"], 13);
    let master = run(media
        .decode(dir.read("layered.wav")?, 0)
        .args(["-f", "f32le", "pipe:1"]))?;
    assert!(render("late.wav", Some([71234, 171111]))? == master[71234 * 4..171111 * 4]);
    let limit = media.doctor()?["audio_input_limit"].as_u64().unwrap() as usize;
    let sounds = &mut layered.storyline.as_mut().unwrap()[0].sounds;
    let mut extra = sounds[0].clone();
    extra.gain_points.clear();
    sounds.resize(limit, extra);
    save(layered, 5)?;
    let error = render("excess.wav", None).unwrap_err();
    assert!(
        error.to_string().contains(&format!(
            "{} simultaneous audio inputs at sample 52000",
            limit + 4
        )),
        "{error}"
    );
    assert!(!dir.exists("excess.wav")?);
    fs::remove_file(temp.0.join("ref.wav"))?;
    assert!(render("after.wav", Some([150000, 172000]))? == master[150000 * 4..]);
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn av1_picture_and_big_endian_aiff_audio() -> Result<()> {
    let media = Media::bundled()?;
    let report = media.doctor()?;
    let codecs = report["input_codecs"].as_array().unwrap();
    assert_eq!(
        input_codec(" V....D av1  Alliance for Open Media AV1"),
        None
    );
    assert!(codecs.contains(&json!("av1")));
    for excluded in ["=", "subrip", "wrapped_avframe", "sonic", "libdav1d"] {
        assert!(!codecs.contains(&json!(excluded)), "{excluded}");
    }
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    let gray_av1_keyframe = [
        18, 0, 10, 10, 0, 0, 0, 2, 175, 255, 159, 95, 48, 8, 50, 8, 16, 0, 128, 0, 50, 76, 127, 64,
    ];
    dir.create("gray.ivf", |mut out| {
        out.write_all(b"DKIF\0\0\x20\0AV01\x40\0\x40\0")?;
        for field in [1u32, 1, 1, 0, gray_av1_keyframe.len() as u32, 0, 0] {
            out.write_all(&field.to_le_bytes())?;
        }
        out.write_all(&gray_av1_keyframe)?;
        Ok(())
    })?;
    dir.create("mic.aiff", |mut out| {
        let mut samples = Vec::new();
        for i in 0..48000 {
            let tone = (std::f64::consts::TAU * i as f64 / 48.).sin();
            samples.extend_from_slice(&((tone * 524288.) as i32).to_be_bytes()[1..]);
        }
        let bytes = samples.len() as u32;
        out.write_all(b"FORM")?;
        out.write_all(&(bytes + 46).to_be_bytes())?;
        out.write_all(b"AIFFCOMM\0\0\0\x12\0\x01")?;
        out.write_all(&48000u32.to_be_bytes())?;
        out.write_all(b"\0\x18\x40\x0e\xbb\x80\0\0\0\0\0\0SSND")?;
        out.write_all(&(bytes + 8).to_be_bytes())?;
        out.write_all(&[0; 8])?;
        out.write_all(&samples)?;
        Ok(())
    })?;
    let edit = serde_json::from_value(json!({
        "size":[64,64],"rate":[1,1],"start_ms":0,"end_ms":1000,
        "sources":{"cam":{"file":"gray.ivf"},"mic":{"file":"mic.aiff","gain_db":0}},
        "shots":[{"at_ms":0,"angle":"cam"}]
    }))?;
    media.change(&dir, &dir, "input.clive", 0, Change::Apply(edit), false)?;
    let project = Project::load(&dir, "input.clive")?;
    dir.create("out.webm", |file| {
        media.render(&project, &dir, file, Preset::CpuFallback, None)
    })?;
    let formats = report["input_formats"].as_array().unwrap();
    let meta = media.probe(dir.read("out.webm")?)?;
    assert!(formats.contains(&meta["format"]["format_name"]));
    assert!(!formats.contains(&json!("lavfi")));
    let pixels = run(media
        .decode(dir.read("out.webm")?, 0)
        .args(["-an", "-f", "rawvideo", "pipe:1"]))?;
    assert_eq!(pixels.len(), 64 * 64 * 3 / 2);
    assert!(pixels.iter().all(|v| v.abs_diff(128) <= 2));
    let audio = media.waveform(dir.read("out.webm")?)?;
    assert_eq!(audio.len(), 8000);
    let mut cycle = [0.; 8];
    for (i, sample) in audio.iter().enumerate() {
        cycle[i % 8] += sample / 1000.;
    }
    let amplitude = cycle.into_iter().map(f32::abs).fold(0., f32::max);
    assert!(
        (0.06..0.11).contains(&amplitude),
        "1 kHz amplitude {amplitude}"
    );
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn scan_samples_real_timestamps_and_places_sheet_tiles_in_order() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("pixels.y4m", |mut f| {
        writeln!(f, "YUV4MPEG2 W64 H36 F10:1 Ip A1:1 C420")?;
        for y in [16, 16, 235, 235, 16, 235, 16] {
            writeln!(f, "FRAME")?;
            f.write_all(&[y; 64 * 36])?;
            f.write_all(&[128; 64 * 18])?;
        }
        Ok(())
    })?;
    dir.create("vfr.webm", |out| {
        let status = media
            .decode(dir.read("pixels.y4m")?, 0)
            .args([
                "-vf",
                "setpts='if(gte(N,2),N+5,N)'",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libvpx-vp9",
                "-lossless",
                "1",
                "-f",
                "webm",
                "fd:",
            ])
            .stdout(out)
            .status()?;
        assert!(status.success());
        Ok(())
    })?;
    let range = Scan {
        start_ms: 100,
        end_ms: 1100,
        step_ms: 100,
    };
    let video = |range| {
        media.scan(
            dir.read("vfr.webm")?,
            Track::Video,
            range,
            Some([0, 64]),
            None,
        )
    };
    let scan = video(range)?;
    assert_eq!(scan["count"], 5);
    assert_eq!(scan["rows"][0], json!({"pts_us":100000,"change":null}));
    assert_eq!(scan["rows"][1]["pts_us"], 700000);
    assert!(scan["rows"][1]["change"].as_f64().unwrap() > 250.);
    assert_eq!(scan["rows"][2]["change"], 0.);
    assert_eq!(scan["summary"]["last_us"], 1000000);
    assert_eq!(
        video(Scan {
            step_ms: 0,
            ..range
        })?["rows"],
        scan["rows"]
    );
    let sparse = video(Scan {
        step_ms: 500,
        ..range
    })?;
    assert_eq!(sparse["count"], 2);
    assert_eq!(sparse["rows"][0]["pts_us"], 100000);
    assert_eq!(sparse["rows"][1]["pts_us"], 700000);
    let sheet = dir.create("tiles.png", |out| {
        media.sheet(dir.read("vfr.webm")?, range, out)
    })?;
    assert_eq!(sheet["frames"], scan["rows"]);
    let rgb = run(media
        .decode(dir.read("tiles.png")?, 0)
        .args(["-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"]))?;
    assert_eq!(rgb.len(), 640 * 180 * 3);
    for (i, light) in [false, true, true, false, true, false, false, false]
        .into_iter()
        .enumerate()
    {
        let center = (i / 4 * 90 + 45) * 640 + i % 4 * 160 + 80;
        assert_eq!(rgb[center * 3] > 128, light);
    }
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn scan_bounds_audio_pages_and_invalidates_cached_measurements() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("source.wav", |out| {
        let status = media
            .tool("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=f=1000:r=48000:d=9",
                "-af",
                "aeval='if(between(n,48000,71999),0,0.5)'",
                "-c:a",
                "pcm_s24le",
                "-f",
                "wav",
                "fd:",
            ])
            .stdout(out)
            .status()?;
        assert!(status.success());
        Ok(())
    })?;
    let range = Scan {
        start_ms: 750,
        end_ms: 1760,
        step_ms: 250,
    };
    let audio = |range, page| {
        media.scan(
            dir.read("source.wav")?,
            Track::Audio { silence_db: -40 },
            range,
            page,
            Some(&dir),
        )
    };
    let summary = audio(range, None)?;
    assert_eq!(summary["cache"]["hit"], false);
    assert_eq!(summary["summary"]["samples"], 48480);
    assert_eq!(summary["summary"]["silent_samples"], 24000);
    assert!(summary.get("rows").is_none());
    let first = audio(range, Some([0, 3]))?;
    assert_eq!(first["cache"]["hit"], true);
    assert_eq!(first["next"], 3);
    assert_eq!(first["rows"][0]["rms_db"], -6.);
    assert_eq!(first["rows"][0]["peak_db"], -6.);
    assert_eq!(first["rows"][1]["start_sample"], 48000);
    assert_eq!(first["rows"][1]["silent"], true);
    let last = audio(range, Some([3, 3]))?;
    assert_eq!(last["next"], Value::Null);
    assert_eq!(last["rows"][1]["samples"], 480);
    let dense = Scan {
        start_ms: 0,
        end_ms: 8192,
        step_ms: 1,
    };
    let page = audio(dense, Some([0, 64]))?;
    assert_eq!(page["count"], 8192);
    assert_eq!(page["cache"]["hit"], false);
    assert_eq!(page["rows"].as_array().unwrap().len(), 64);
    assert!(
        audio(
            Scan {
                end_ms: 8193,
                ..dense
            },
            None
        )
        .is_err()
    );
    assert!(audio(range, Some([0, 65])).is_err());
    let name = summary["cache"]["file"].as_str().unwrap();
    fs::write(temp.0.join(name), b"corrupt")?;
    assert!(audio(range, None).is_err());
    fs::remove_file(temp.0.join(name))?;
    symlink("source.wav", temp.0.join(name))?;
    assert!(audio(range, None).is_err());
    let path = temp.0.join("source.wav");
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    file.seek(std::io::SeekFrom::End(-9 * 48000 * 3))?;
    file.write_all(&vec![0; 9 * 48000 * 3])?;
    let updated = audio(range, None)?;
    assert_eq!(updated["cache"]["hit"], false);
    assert_eq!(updated["summary"]["silent_samples"], 48480);
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn range_assembly_copies_packets_and_matches_continuous_picture_and_audio() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    dir.create("cam.webm", |out| media.fixture(out, 50, 440, "bt709", 1))?;
    let edit = serde_json::from_value(json!({
        "size":[640,360],"rate":[30000,1001],"fade_ms":10,
        "master_limiter":{"ceiling_db":-6},"max_true_peak_db":-1,
        "sources":{"cam":{"file":"cam.webm"}},
        "storyline":[
            {"id":"intro","source":"cam","range":[55,80],"gain_db":0},
            {"id":"main","source":"cam","range":[3,42],"gain_db":-4,"crossfade":4}
        ]
    }))?;
    media.change(&dir, &dir, "show.clive", 0, Change::Apply(edit), false)?;
    let project = Project::load(&dir, "show.clive")?;
    let render = |name, span| {
        dir.create(name, |out| {
            media.render(&project, &dir, out, Preset::CpuFallback, span)
        })
    };
    let reference = render("all", None)?;
    render("a", Some([0, 1]))?;
    render("b", Some([1, 23]))?;
    render("c", Some([23, 60]))?;
    let assemble = |parts: &[&str]| {
        dir.create("joined", |out| {
            let files = parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            media.assemble(&project, &dir, &dir, out, &files)
        })
    };
    for (parts, reason) in [
        (["a", "c"], "gap"),
        (["a", "a"], "overlap"),
        (["a", "b"], "missing frames"),
        (["all", "c"], "bounded"),
    ] {
        let error = assemble(&parts).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
        assert!(!temp.0.join("joined").exists());
    }
    let report = assemble(&["a", "b", "c"])?;
    assert_eq!(report["frames"], 60);
    assert_eq!(report["samples"], 96096);
    assert_eq!(report["max_true_peak_db"], -1.);
    for key in ["sample_peak_db", "true_peak_db"] {
        assert!(report[key].is_number());
        assert_eq!(report[key], reference[key]);
    }
    let packets = |name| -> Result<Vec<Value>> {
        let data = run(media.tool("ffprobe").stdin(dir.read(name)?).args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts,flags,data_hash",
            "-show_data_hash",
            "sha256",
            "-of",
            "json",
            "fd:",
        ]))?;
        Ok(serde_json::from_slice::<Value>(&data)?["packets"]
            .as_array()
            .unwrap()
            .clone())
    };
    let joined = packets("joined")?;
    let continuous = packets("all")?;
    let mut originals = packets("a")?;
    originals.extend(packets("b")?);
    originals.extend(packets("c")?);
    assert_eq!(joined.len(), 60);
    for (i, packet) in joined.iter().enumerate() {
        assert_eq!(packet["pts"], continuous[i]["pts"]);
        assert!(packet["data_hash"].is_string());
        assert_eq!(packet["data_hash"], originals[i]["data_hash"]);
        if [0, 1, 23].contains(&i) {
            assert!(packet["flags"].as_str().unwrap().starts_with('K'));
        }
    }
    let audio = |name| {
        run(media
            .decode(dir.read(name)?, 0)
            .args(["-vn", "-f", "f32le", "pipe:1"]))
    };
    assert!(audio("all")? == audio("joined")?);
    let reference = media.strip(dir.read("all")?)?;
    let result = media.strip(dir.read("joined")?)?;
    assert_eq!(reference.len(), result.len());
    const STRIP: usize = 640 * 4 * 3 / 2;
    for (a, b) in reference
        .as_chunks::<STRIP>()
        .0
        .iter()
        .zip(result.as_chunks::<STRIP>().0)
    {
        let error: usize = a
            .iter()
            .zip(b)
            .map(|(&x, &y)| usize::from(x.abs_diff(y)))
            .sum();
        assert!(error < a.len(), "mean strip error exceeds one level");
    }
    Ok(())
}

#[test]
#[ignore = "requires scripts/build-media"]
fn cuts_and_video_comparison_measure_independent_frame_ranges() -> Result<()> {
    let media = Media::bundled()?;
    let temp = Scratch::new();
    let dir = Directory::open(&temp.0)?;
    for (file, frames, fps) in [
        ("a.y4m", 100, "30000:1001"),
        ("b.y4m", 132, "30:1"),
        ("delayed.y4m", 132, "30:1"),
        ("ref.y4m", 100, "30000:1001"),
        ("rapid.y4m", 20, "30000:1001"),
        ("insert.y4m", 100, "30000:1001"),
    ] {
        dir.create(file, |mut out| {
            writeln!(out, "YUV4MPEG2 W64 H64 F{fps} Ip A1:1 C420jpeg")?;
            for at in 0..frames {
                let (frame, chroma) = match file {
                    "a.y4m" => (at, 60),
                    "insert.y4m" => (at, if at == 50 { 80 } else { 60 }),
                    "b.y4m" => (at - 32, 196),
                    "delayed.y4m" => (at - 34, 196),
                    "rapid.y4m" => match at {
                        4 => (4, 128),
                        12 | 14 => (0, 60),
                        13 => (0, 196),
                        _ => (0, 128),
                    },
                    _ => match at {
                        0..17 | 41 => (at, 60),
                        17..41 | 42..59 => (at, 196),
                        59..79 => (0, 128),
                        79 => (4, 72),
                        _ => (at, 16),
                    },
                };
                let mut pixels = [chroma; 64 * 64 * 3 / 2];
                for (i, y) in pixels[..64 * 64].iter_mut().enumerate() {
                    *y = if (i as i32 + 8 * frame) & 32 == 0 {
                        32
                    } else {
                        224
                    };
                }
                writeln!(out, "FRAME")?;
                out.write_all(&pixels)?;
            }
            Ok(())
        })?;
    }
    let rate = [30000, 1001];
    let report = media.cuts(&dir, "ref.y4m", rate)?;
    let cuts = report["cuts"].as_array().unwrap();
    assert_eq!(report["start_frame"], 0);
    assert_eq!(report["end_frame"], 100);
    let boundaries = |rows: &[Value]| {
        rows.iter()
            .map(|row| row["frame"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(boundaries(cuts), [17, 41, 42, 59, 79, 80]);
    assert_eq!(cuts[3]["at_ms"], 1969);
    assert_eq!(cuts[3]["inspect_ms"], 1968);

    let double = [60000, 1001];
    let motion = media.cuts(&dir, "a.y4m", double)?;
    assert_eq!(motion["cuts"], json!([]));
    let rapid = media.cuts(&dir, "rapid.y4m", double)?;
    let jumps = rapid["cuts"].as_array().unwrap();
    assert_eq!(boundaries(jumps), [8, 10, 24, 26, 28, 30]);
    assert!((40.0..50.0).contains(&jumps[3]["score"].as_f64().unwrap()));

    let sources = [("a", ("a.y4m", 0)), ("b", ("b.y4m", 1050))].into();
    let ranges = [[0, 17], [17, 41], [41, 42], [43, 59]];
    let result = media.compare_video(&dir, "ref.y4m", rate, &sources, &ranges)?;
    let rows = result["ranges"].as_array().unwrap();
    assert_eq!(rows.len(), ranges.len());
    for ((row, [start, end]), id) in rows.iter().zip(ranges).zip(["a", "b", "a", "b"]) {
        assert_eq!(row["start_frame"], start);
        assert_eq!(row["end_frame"], end);
        for source in sources.keys() {
            assert_eq!(row["scores"][*source]["frames"], end - start);
        }
        assert_eq!(row["scores"][id]["mean_error"], 0.);
    }
    let insert = media.compare_video(&dir, "insert.y4m", rate, &sources, &[[40, 80]])?;
    let a = &insert["ranges"][0]["scores"]["a"];
    assert_eq!(a["max_error_frame"], 50);
    assert!(a["max_error"].as_f64().unwrap() > 5.);
    assert!((0.1..0.5).contains(&a["mean_error"].as_f64().unwrap()));
    let offsets = [
        ("early", ("a.y4m", 17)),
        ("late", ("b.y4m", -1018)),
        ("absent", ("a.y4m", -4000)),
    ]
    .into();
    let motion = media.compare_video(&dir, "a.y4m", [60000, 1001], &offsets, &[])?;
    let scores = &motion["ranges"][0]["scores"];
    assert_eq!(scores["early"]["end_frame"], 199);
    assert_eq!(scores["late"]["start_frame"], 61);
    assert_eq!(scores["late"]["frames"], 139);
    assert_eq!(scores["absent"]["frames"], 0);
    assert!(scores["absent"]["mean_error"].is_null());

    let delayed = [("b", ("b.y4m", -50))].into();
    let aligned = media.compare_video(&dir, "delayed.y4m", [30, 1], &delayed, &[])?;
    let b = &aligned["ranges"][0]["scores"]["b"];
    assert_eq!(b["start_frame"], 2);
    assert_eq!(b["frames"], 130);
    assert_eq!(b["mean_error"], 0.);
    for invalid in [vec![[0, 5], [4, 10]], vec![[10, 10]], vec![[99, 101]]] {
        assert!(
            media
                .compare_video(&dir, "ref.y4m", rate, &sources, &invalid)
                .is_err()
        );
    }

    dir.create("held.webm", |out| {
        let status = media
            .decode(dir.read("ref.y4m")?, 0)
            .args([
                "-vf",
                "trim=end_frame=40,setpts='PTS+30*gte(N,17)'",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libvpx-vp9",
                "-f",
                "webm",
                "fd:",
            ])
            .stdout(out)
            .status()?;
        assert!(status.success());
        Ok(())
    })?;
    let held = media.cuts(&dir, "held.webm", rate)?;
    assert_eq!(held["cuts"].as_array().unwrap().len(), 1);
    assert_eq!(held["cuts"][0]["frame"], 47);
    assert_eq!(held["cuts"][0]["at_ms"], 1568);
    assert_eq!(held["end_frame"], 70);
    Ok(())
}
