//! Test videos, and an independent look at what was exported. Both use the `ffmpeg` on PATH, which is only
//! ever a test tool: nothing links to it and it doesn't ship.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use saycut_core::{Action, Edits, PastEnd};
use saycut_media::{Decode, Done, Info, export, probe};
use saycut_render::Gpu;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use std::{env, fs};

pub const SECOND: i64 = 1_000_000;

fn folder() -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("videos");
    fs::create_dir_all(&folder).unwrap();
    folder
}

pub fn ffmpeg(args: &[&str]) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-v", "error", "-nostdin", "-y"])
        .args(args)
        .output();
    let out = out.expect("these tests need ffmpeg on PATH");
    let complaints = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && complaints.is_empty(),
        "ffmpeg {args:?}: {complaints}"
    );
    out.stdout
}

/// Red, green, blue and yellow corners say which way up it is. The strip in the middle counts frames in binary.
fn picture(size: &str, rate: u32, seconds: u32) -> String {
    let bits: String = (0..8)
        .map(|k| {
            let on = format!("mod(floor(n/{}),2)", 1 << k);
            format!(
                ",drawbox=x=iw/4+{k}*iw/16:y=ih*3/8:w=iw/16:h=ih/4:c=white:t=fill:enable='{on}'"
            )
        })
        .collect();
    let corner =
        |x: &str, y: &str, c: &str| format!(",drawbox=x={x}:y={y}:w=iw/4:h=ih/4:c={c}:t=fill");
    let corners = corner("0", "0", "red")
        + &corner("iw*3/4", "0", "green")
        + &corner("0", "ih*3/4", "blue")
        + &corner("iw*3/4", "ih*3/4", "yellow");
    format!(
        "color=c=gray:s={size}:r={rate}:d={seconds}{corners},drawbox=x=iw/4:y=ih*3/8:w=iw/2:h=ih/4:c=black:t=fill{bits}"
    )
}

/// A 10 ms beep every half second.
const BEEPS: &str = "aevalsrc='if(lt(mod(t,0.5),0.01),0.8*sin(2*PI*2000*t),0)':s=48000";
const X264: &str = "-c:v libx264 -profile:v high -pix_fmt yuv420p -preset veryfast -crf 16 -x264-params scenecut=0";
const TAGS: &str = "-colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv";

static MAKING: Mutex<()> = Mutex::new(());

/// Makes a test video the first time it is asked for.
pub fn video(name: &str) -> PathBuf {
    let path = folder().join(name);
    let _one_at_a_time = MAKING.lock().unwrap_or_else(|e| e.into_inner());
    if path.exists() {
        return path;
    }
    let part = folder().join(format!("part-{}-{name}", std::process::id()));
    let small = picture("320x180", 30, 4);
    let make = |picture: &str, sound: Option<&str>, options: &str| {
        // Tagged before encoding, so the colours are really converted to BT.709 and not only labelled.
        let picture = format!("{picture},scale=out_color_matrix=bt709:out_range=tv");
        let mut args = vec!["-f", "lavfi", "-i", &picture];
        if let Some(sound) = sound {
            args.extend(["-f", "lavfi", "-i", sound, "-shortest"]);
        }
        args.extend(options.split_whitespace());
        args.push(part.to_str().unwrap());
        ffmpeg(&args);
    };
    let stereo = format!("{BEEPS}:c=stereo:d=4").replace(
        "0)':",
        "0)|if(lt(mod(t,0.5),0.01),0.8*sin(2*PI*2000*t),0)':",
    );
    let mono = format!("{BEEPS}:d=4");
    let from = |name: &str, before: &str, after: &str| {
        let input = folder().join(name);
        let mut args: Vec<&str> = before.split_whitespace().collect();
        args.extend(["-i", input.to_str().unwrap()]);
        args.extend(after.split_whitespace());
        args.push(part.to_str().unwrap());
        ffmpeg(&args);
    };
    match name {
        "phone.mp4" => make(
            &small,
            Some(&stereo),
            &format!("{X264} {TAGS} -g 30 -bf 2 -c:a aac -b:a 128k"),
        ),
        "open.mp4" => make(
            &small,
            Some(&stereo),
            &format!("{X264}:open-gop=1 {TAGS} -g 30 -bf 2 -c:a aac"),
        ),
        "plain.mp4" => make(
            &small,
            Some(&stereo),
            &format!("{X264} {TAGS} -g 30 -bf 0 -c:a aac -b:a 128k"),
        ),
        "silent.mp4" => make(&small, None, &format!("{X264} {TAGS} -g 30 -bf 2")),
        "mono.mp4" => make(
            &small,
            Some(&mono),
            &format!("{X264} {TAGS} -g 30 -bf 2 -c:a aac -ar 22050"),
        ),
        "vfr.mp4" => {
            let uneven = format!("{small},select='lt(n,40)+not(mod(n,3))'");
            make(
                &uneven,
                Some(&stereo),
                &format!("{X264} {TAGS} -g 30 -bf 2 -fps_mode vfr -c:a aac"),
            );
        }
        "odd.webm" => make(
            &picture("853x481", 30, 2),
            Some(&stereo),
            &format!(
                "-c:v libvpx-vp9 -pix_fmt yuv420p -deadline realtime -cpu-used 8 -crf 20 -b:v 0 {TAGS} -c:a libopus"
            ),
        ),
        "hd.mp4" => make(
            &picture("1280x720", 30, 2),
            Some(&stereo),
            &format!("{X264} {TAGS} -g 30 -bf 2 -c:a aac"),
        ),
        "hdr.mp4" => {
            let x265 = "log-level=none:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:range=limited:keyint=30:open-gop=0";
            make(
                &format!(
                    "{},zscale=tin=bt709:min=bt709:pin=bt709:rin=tv:t=smpte2084:m=bt2020nc:p=bt2020:r=tv:npl=203,format=yuv420p10le,setparams=colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084",
                    picture("640x360", 30, 2)
                        + ",format=yuv444p,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv"
                ),
                Some(&stereo),
                &format!(
                    "-c:v libx265 -preset ultrafast -crf 14 -x265-params {x265} -tag:v hvc1 -c:a aac"
                ),
            );
        }
        // Every other frame is up five times as long.
        "uneven.mp4" => make(
            &(picture("640x360", 30, 3) + ",setpts='(floor(N/2)*6+mod(N,2))/30/TB'"),
            None,
            &format!("{X264} {TAGS} -g 60 -bf 3 -b_strategy 0 -fps_mode passthrough"),
        ),
        "turned.mp4" => {
            drop(_one_at_a_time);
            video("phone.mp4");
            from("phone.mp4", "-display_rotation 90", "-c copy");
        }
        "long.mp4" => {
            let minute = folder().join("minute.mp4");
            let source = format!("{},scale=128:72", picture("128x72", 10, 60));
            let sound = format!("{BEEPS}:d=60");
            let options = format!("{X264} {TAGS} -g 50 -bf 2 -c:a aac -b:a 32k");
            let mut args = vec!["-f", "lavfi", "-i", &source, "-f", "lavfi", "-i", &sound];
            args.extend(options.split_whitespace());
            args.push(minute.to_str().unwrap());
            ffmpeg(&args);
            from("minute.mp4", "-stream_loop 119", "-c copy");
        }
        "cut-short.mp4" => {
            drop(_one_at_a_time);
            let whole = video("phone.mp4");
            let start = folder().join("start.mp4");
            ffmpeg(&[
                "-i",
                whole.to_str().unwrap(),
                "-c",
                "copy",
                "-movflags",
                "+faststart",
                start.to_str().unwrap(),
            ]);
            let bytes = fs::read(start).unwrap();
            fs::write(&part, &bytes[..bytes.len() * 6 / 10]).unwrap();
        }
        "مقطع 🎬.mp4" => {
            drop(_one_at_a_time);
            fs::copy(video("phone.mp4"), &part).unwrap();
        }
        _ => panic!("no recipe for {name}"),
    }
    // Another test program may have made it at the same moment, and may have it open.
    if fs::rename(&part, &path).is_err() {
        assert!(path.exists(), "couldn't make {name}");
        let _ = fs::remove_file(&part);
    }
    path
}

/// A folder of our own that goes away with the test.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "out-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub static GPU: LazyLock<Gpu> = LazyLock::new(|| Gpu::headless().unwrap());

pub struct Exported {
    pub info: Info,
    pub edits: Edits,
    pub done: Done,
    pub _folder: Folder,
}

pub fn edits(info: &Info, actions: &[Action]) -> Edits {
    let mut edits = Edits::new(info.source());
    edits.apply(actions, PastEnd::Refuse).unwrap();
    edits
}

pub fn run(input: &Path, actions: &[Action]) -> Exported {
    run_with(input, actions, Decode::Hardware)
}

pub fn run_with(input: &Path, actions: &[Action], decode: Decode) -> Exported {
    let info = probe(input).unwrap();
    let edits = edits(&info, actions);
    let folder = Folder::new();
    let to = folder.0.join("out.mp4");
    let mut last = 0.0;
    let mut progress = |now: f64| {
        assert!(
            (last..=1.0).contains(&now),
            "progress went from {last} to {now}"
        );
        last = now;
    };
    let done = export(
        &info,
        &edits,
        &to,
        Some(&GPU),
        decode,
        &AtomicBool::new(false),
        &mut progress,
    )
    .unwrap();
    assert_eq!(done.bytes, fs::metadata(&done.path).unwrap().len());
    Exported {
        info,
        edits,
        done,
        _folder: folder,
    }
}

/// Every frame of a file as RGB, decoded by the other FFmpeg.
pub struct Seen {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<(f64, Vec<u8>)>,
}

pub fn probe_text(path: &Path, args: &[&str]) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error"])
        .args(args)
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output();
    String::from_utf8(out.unwrap().stdout).unwrap()
}

/// From the first frame to the end of the last, in seconds. Adding up is safer than believing the header.
pub fn picture_length(path: &Path) -> f64 {
    let text = probe_text(
        path,
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts_time,duration_time",
        ],
    );
    let times: Vec<(f64, f64)> = text
        .lines()
        .filter_map(|l| {
            let mut parts = l.split(',');
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .collect();
    let first = times.iter().map(|t| t.0).fold(f64::MAX, f64::min);
    times.iter().map(|t| t.0 + t.1).fold(f64::MIN, f64::max) - first
}

/// Length in seconds of `v:0`, `a:0` or the whole file.
pub fn length(path: &Path, stream: Option<&str>) -> f64 {
    let text = match stream {
        Some(stream) => probe_text(
            path,
            &[
                "-select_streams",
                stream,
                "-show_entries",
                "stream=duration",
            ],
        ),
        None => probe_text(path, &["-show_entries", "format=duration"]),
    };
    // WebM only keeps one length for the whole file.
    if stream.is_some() && text.starts_with("N/A") {
        return length(path, None);
    }
    text.trim()
        .trim_end_matches(',')
        .parse()
        .unwrap_or_else(|_| panic!("no duration in {text:?}"))
}

pub fn look_at(path: &Path) -> Seen {
    let text = probe_text(
        path,
        &["-select_streams", "v:0", "-show_entries", "frame=pts_time"],
    );
    let times: Vec<f64> = text
        .lines()
        .filter_map(|l| l.split(',').next()?.parse().ok())
        .collect();
    // The first frame alone tells the size after any turn.
    let name = path.to_str().unwrap();
    let bmp = ffmpeg(&[
        "-i",
        name,
        "-frames:v",
        "1",
        "-f",
        "image2pipe",
        "-c:v",
        "bmp",
        "-pix_fmt",
        "bgr24",
        "-",
    ]);
    let number =
        |at: usize| i32::from_le_bytes(bmp[at..at + 4].try_into().unwrap()).unsigned_abs() as usize;
    let (width, height) = (number(18), number(22));
    let pixels = ffmpeg(&[
        "-i",
        name,
        "-map",
        "0:v:0",
        "-fps_mode",
        "passthrough",
        "-enc_time_base",
        "1:90000",
        "-sws_flags",
        "accurate_rnd+full_chroma_int",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-",
    ]);
    let frames: Vec<Vec<u8>> = pixels
        .chunks(width * height * 3)
        .map(<[u8]>::to_vec)
        .collect();
    assert_eq!(
        frames.len(),
        times.len(),
        "{name}: frames decoded and frames listed differ"
    );
    Seen {
        width,
        height,
        frames: times.into_iter().zip(frames).collect(),
    }
}

impl Seen {
    pub fn pixel(&self, frame: usize, x: f64, y: f64) -> [u8; 3] {
        let at =
            ((y * self.height as f64) as usize * self.width + (x * self.width as f64) as usize) * 3;
        self.frames[frame].1[at..at + 3].try_into().unwrap()
    }

    /// Top left, top right, bottom left, bottom right.
    pub fn corners(&self, frame: usize) -> String {
        [(0.02, 0.02), (0.98, 0.02), (0.02, 0.98), (0.98, 0.98)]
            .map(|(x, y)| match self.pixel(frame, x, y) {
                [r, g, b] if r > 180 && g < 60 && b < 60 => 'r',
                [r, g, b] if r < 60 && g > 90 && b < 60 => 'g',
                [r, g, b] if r < 60 && g < 60 && b > 180 => 'b',
                [r, g, b] if r > 180 && g > 180 && b < 60 => 'y',
                [r, g, b] if r < 20 && g < 20 && b < 20 => '-',
                _ => '?',
            })
            .iter()
            .collect()
    }

    /// The number in the strip. Only when the whole picture is there and upright.
    pub fn count(&self, frame: usize) -> usize {
        (0..8)
            .filter(|k| self.pixel(frame, 0.25 + (f64::from(*k) + 0.5) / 16.0, 0.5)[1] > 110)
            .map(|k| 1 << k)
            .sum()
    }

    pub fn at(&self, time: f64) -> usize {
        self.frames
            .iter()
            .rposition(|(t, _)| *t <= time + 0.001)
            .unwrap()
    }
}

/// Peak signal-to-noise ratio in decibels. Above about 35 two pictures look the same.
pub fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2))
        .sum();
    10.0 * (255.0 * 255.0 * a.len() as f64 / sum.max(0.001)).log10()
}

/// Mono samples at 48 kHz.
pub fn listen(path: &Path) -> Vec<f32> {
    let bytes = ffmpeg(&[
        "-i",
        path.to_str().unwrap(),
        "-map",
        "0:a:0",
        "-ac",
        "1",
        "-ar",
        "48000",
        "-f",
        "f32le",
        "-",
    ]);
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// The middle of each beep, in seconds. Not its start: slowing down makes the beep itself longer.
pub fn beeps(samples: &[f32]) -> Vec<f64> {
    let loudest = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    // (last time heard, loudness, loudness times time)
    let mut found: Vec<(f64, f64, f64)> = Vec::new();
    for (i, sample) in samples
        .iter()
        .enumerate()
        .filter(|(_, s)| s.abs() > loudest * 0.1)
    {
        let (time, power) = (i as f64 / 48000.0, f64::from(*sample).powi(2));
        match found.last_mut().filter(|beep| time - beep.0 < 0.03) {
            Some(beep) => *beep = (time, beep.1 + power, beep.2 + power * time),
            None => found.push((time, power, power * time)),
        }
    }
    found.iter().map(|beep| beep.2 / beep.1).collect()
}
