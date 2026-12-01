//! Make catalog icons displayable everywhere.
//!
//! Arch's AppStream catalog ships its icons as JPEG XL only, which GTK's
//! image loaders (and Qt without KDE's kimageformats) cannot read. Such
//! icons are converted to PNG once, in the background, and cached.

use crate::config::cache_dir;
use crate::model::{Icon, Package, Update};
use anyhow::{Context, Result};
use md5::{Digest, Md5};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

fn cache_path(src: &Path) -> PathBuf {
    let mut h = Md5::new();
    h.update(src.to_string_lossy().as_bytes());
    let key: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    cache_dir().join("icons").join(format!("{key}.png"))
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Decode a JPEG XL file and write it as PNG.
fn jxl_to_png(src: &Path, dst: &Path) -> Result<()> {
    let image = jxl_oxide::JxlImage::builder().open(src).map_err(|e| anyhow::anyhow!("reading JPEG XL: {e}"))?;
    let render = image.render_frame(0).map_err(|e| anyhow::anyhow!("decoding JPEG XL: {e}"))?;
    let mut stream = render.stream();
    let (w, h, c) = (stream.width(), stream.height(), stream.channels());
    let mut buf = vec![0u8; (w * h * c) as usize];
    stream.write_to_buffer(&mut buf);
    let color = match c {
        1 => png::ColorType::Grayscale,
        2 => png::ColorType::GrayscaleAlpha,
        3 => png::ColorType::Rgb,
        4 => png::ColorType::Rgba,
        n => anyhow::bail!("unsupported channel count {n}"),
    };
    std::fs::create_dir_all(dst.parent().unwrap())?;
    let tmp = dst.with_extension("png.tmp");
    {
        let mut enc = png::Encoder::new(BufWriter::new(std::fs::File::create(&tmp)?), w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&buf)?;
    }
    std::fs::rename(tmp, dst)?;
    Ok(())
}

/// Return an icon every front-end can draw (JPEG XL -> cached PNG).
pub fn displayable(icon: &Icon) -> Icon {
    let Icon::File(path) = icon else { return icon.clone() };
    let src = Path::new(path);
    if !path.to_ascii_lowercase().ends_with(".jxl") {
        return icon.clone();
    }
    let dst = cache_path(src);
    let fresh = matches!((mtime(&dst), mtime(src)), (Some(d), Some(s)) if d >= s);
    if fresh || jxl_to_png(src, &dst).is_ok() {
        return Icon::File(dst.display().to_string());
    }
    log::warn!("could not convert icon {path}");
    Icon::None
}

/// Convert icons of many packages, in parallel.
pub fn prepare_packages(pkgs: &mut [Package]) {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunk = pkgs.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for part in pkgs.chunks_mut(chunk) {
            s.spawn(move || {
                for p in part {
                    p.icon = displayable(&p.icon);
                }
            });
        }
    });
}

pub fn prepare_updates(ups: &mut [Update]) {
    for u in ups {
        u.icon = displayable(&u.icon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_jxl_untouched() {
        let i = Icon::File("/x/y.png".into());
        assert_eq!(displayable(&i), i);
        assert_eq!(displayable(&Icon::Themed("firefox".into())), Icon::Themed("firefox".into()));
    }
}
