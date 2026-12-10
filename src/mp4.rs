//! What meta checks in a video before sending it: an MP4 (or MOV) file's
//! frame size, length, and whether its index (`moov`) comes before the
//! media (`mdat`), which Instagram requires. Read from the box headers
//! without loading the media.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use pk_cli_core::CliError;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Seconds.
    pub duration: f64,
    pub moov_first: bool,
    pub bytes: u64,
}

impl VideoInfo {
    /// Vertical 9:16, within 1%.
    pub fn is_nine_sixteen(&self) -> bool {
        self.width > 0 && (self.height as f64 / self.width as f64 - 16.0 / 9.0).abs() < 0.02
    }
}

/// Read `path`'s boxes. Exit 2 for a file that is not an MP4 or MOV with a
/// video track.
pub fn read(path: &Path) -> Result<VideoInfo, CliError> {
    let shown = path.display().to_string();
    let not_video = |why: &str| CliError::Usage(format!("{shown}: {why}"));
    let mut f = File::open(path).map_err(|e| CliError::Usage(format!("{shown}: {e}")))?;
    let bytes = f
        .metadata()
        .map_err(|e| CliError::Usage(format!("{shown}: {e}")))?
        .len();
    let mut pos = 0u64;
    let mut seen_ftyp = false;
    let mut mdat_seen = false;
    let mut moov: Option<(Vec<u8>, bool)> = None;
    while pos + 8 <= bytes {
        f.seek(SeekFrom::Start(pos)).map_err(|e| not_video(&e.to_string()))?;
        let mut head = [0u8; 16];
        let n = read_up_to(&mut f, &mut head)?;
        if n < 8 {
            break;
        }
        let mut size = u32::from_be_bytes(head[0..4].try_into().unwrap()) as u64;
        let kind = &head[4..8];
        let mut header = 8;
        if size == 1 && n >= 16 {
            size = u64::from_be_bytes(head[8..16].try_into().unwrap());
            header = 16;
        } else if size == 0 {
            size = bytes - pos;
        }
        if size < header || pos + size > bytes {
            return Err(not_video("its boxes do not add up; it is not a whole MP4 file"));
        }
        if pos == 0 && kind != b"ftyp" {
            return Err(not_video("not an MP4 or MOV file (no `ftyp` box first)"));
        }
        match kind {
            b"ftyp" => seen_ftyp = true,
            b"mdat" => mdat_seen = true,
            b"moov" => {
                if size > 64 * 1024 * 1024 {
                    return Err(not_video("its index (`moov`) is larger than 64 MB"));
                }
                let mut body = vec![0u8; (size - header) as usize];
                f.seek(SeekFrom::Start(pos + header))
                    .map_err(|e| not_video(&e.to_string()))?;
                f.read_exact(&mut body).map_err(|e| not_video(&e.to_string()))?;
                moov = Some((body, !mdat_seen));
            }
            _ => {}
        }
        pos += size;
    }
    if !seen_ftyp {
        return Err(not_video("not an MP4 or MOV file"));
    }
    let (moov, moov_first) = moov.ok_or_else(|| not_video("it has no index (`moov` box)"))?;
    let duration = mvhd_duration(&moov).ok_or_else(|| not_video("its length does not read (`mvhd`)"))?;
    let (width, height) = video_size(&moov).ok_or_else(|| not_video("it has no video track"))?;
    Ok(VideoInfo {
        width,
        height,
        duration,
        moov_first,
        bytes,
    })
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> Result<usize, CliError> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(CliError::Usage(format!("reading the video: {e}"))),
        }
    }
    Ok(n)
}

/// The child boxes of a container's body: (type, body).
fn children(body: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= body.len() {
        let size = u32::from_be_bytes(body[i..i + 4].try_into().unwrap()) as usize;
        let kind = &body[i + 4..i + 8];
        let (start, end) = match size {
            0 => (i + 8, body.len()),
            1 if i + 16 <= body.len() => {
                let big = u64::from_be_bytes(body[i + 8..i + 16].try_into().unwrap()) as usize;
                (i + 16, i.saturating_add(big))
            }
            s => (i + 8, i.saturating_add(s)),
        };
        if end > body.len() || end < start {
            break;
        }
        out.push((kind, &body[start..end]));
        i = end;
    }
    out
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|s| u32::from_be_bytes(s.try_into().unwrap()))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    b.get(at..at + 8).map(|s| u64::from_be_bytes(s.try_into().unwrap()))
}

fn mvhd_duration(moov: &[u8]) -> Option<f64> {
    let (_, b) = children(moov).into_iter().find(|(k, _)| *k == b"mvhd")?;
    let (scale, dur) = if b.first()? == &1 {
        (be32(b, 20)?, be64(b, 24)?)
    } else {
        (be32(b, 12)?, be32(b, 16)? as u64)
    };
    (scale > 0).then(|| dur as f64 / scale as f64)
}

/// The first track with a frame size: the video's.
fn video_size(moov: &[u8]) -> Option<(u32, u32)> {
    children(moov)
        .into_iter()
        .filter(|(k, _)| *k == b"trak")
        .find_map(|(_, trak)| {
            let (_, t) = children(trak).into_iter().find(|(k, _)| *k == b"tkhd")?;
            let at = if t.first()? == &1 { 88 } else { 76 };
            let (w, h) = (be32(t, at)? >> 16, be32(t, at + 4)? >> 16);
            (w > 0 && h > 0).then_some((w, h))
        })
}

/// A minimal MP4 with this frame size and length, for the tests: `ftyp`,
/// a `moov` with `mvhd` and one video `tkhd`, and a small `mdat`.
#[doc(hidden)]
pub fn synthetic(width: u32, height: u32, seconds: u32, moov_first: bool) -> Vec<u8> {
    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&(seconds * 1000).to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[76..80].copy_from_slice(&(width << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(height << 16).to_be_bytes());
    let trak = boxed(b"trak", &boxed(b"tkhd", &tkhd));
    let moov = boxed(b"moov", &[boxed(b"mvhd", &mvhd), trak].concat());
    let mut ftyp_body = b"isom".to_vec();
    ftyp_body.extend_from_slice(&[0, 0, 2, 0]);
    let ftyp = boxed(b"ftyp", &ftyp_body);
    let mdat = boxed(b"mdat", &[0u8; 64]);
    if moov_first {
        [ftyp, moov, mdat].concat()
    } else {
        [ftyp, mdat, moov].concat()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> tempfile_path::Path {
        tempfile_path::Path::with(bytes)
    }

    mod tempfile_path {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        pub struct Path(pub std::path::PathBuf);
        impl Path {
            pub fn with(bytes: &[u8]) -> Path {
                let n = N.fetch_add(1, Ordering::SeqCst);
                let p = std::env::temp_dir().join(format!("meta-mp4-{}-{n}.mp4", std::process::id()));
                std::fs::write(&p, bytes).unwrap();
                Path(p)
            }
        }
        impl Drop for Path {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }

    #[test]
    fn a_vertical_clip_reads() {
        let f = file(&synthetic(1080, 1920, 12, true));
        let v = read(&f.0).unwrap();
        assert_eq!((v.width, v.height, v.duration, v.moov_first), (1080, 1920, 12.0, true));
        assert!(v.is_nine_sixteen());
    }

    #[test]
    fn a_square_clip_with_its_index_last_reads() {
        let f = file(&synthetic(1080, 1080, 15, false));
        let v = read(&f.0).unwrap();
        assert!(!v.moov_first);
        assert!(!v.is_nine_sixteen());
    }

    #[test]
    fn other_files_are_refused() {
        let f = file(b"hello, this is not a video at all");
        assert_eq!(read(&f.0).unwrap_err().exit_code(), 2);
        let mut cut = synthetic(1080, 1920, 12, true);
        cut.truncate(cut.len() - 10);
        let f = file(&cut);
        assert_eq!(read(&f.0).unwrap_err().exit_code(), 2);
    }
}
