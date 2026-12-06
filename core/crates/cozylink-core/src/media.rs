//! 图片缩略图：随消息自动拉取的那一份（需求 FR-4.5 / FR-5.1）。
//!
//! 目标很朴素——**一眼看出是什么图**，不做还原，所以参数抠得很紧：
//! 最长边 512、JPEG、体积上限 64 KiB。
//!
//! 与需求文档的一处偏差：原文写 "WebP q75"，但有损 WebP 编码要 `libwebp`（C 依赖），
//! 三平台交叉编译会多一堆事。改用 JPEG q75，体积目标不变；编码器纯 Rust，
//! 安卓/桌面同一份代码。解码仍支持 WebP，用户发来的 webp 也能出缩略图。

use std::io::Cursor;
use std::path::Path;

use image::ImageEncoder;

use crate::error::{Error, Result};

/// 缩略图最长边
pub const MAX_SIDE: u32 = 512;
/// 缩略图体积上限（超过就降质量、再不行就缩尺寸）
pub const MAX_BYTES: usize = 64 * 1024;
/// 缩略图统一编码格式
pub const THUMB_MIME: &str = "image/jpeg";

#[derive(Debug)]
pub struct Thumb {
    /// 编码后的图片字节
    pub data: Vec<u8>,
    /// 原图尺寸（消息里要记，界面上按比例占位）
    pub width: u32,
    pub height: u32,
    /// 极小的模糊预览（约 28 字符）。缩略图还没拉到、或源离线时靠它显示"大概是张什么图"
    pub blurhash: String,
}

/// 能不能做缩略图。动图与矢量图不做：前者截一帧会误导，后者本来就没有位图。
pub fn is_thumbable(mime: &str) -> bool {
    mime.starts_with("image/") && !mime.contains("svg") && !mime.contains("gif")
}

/// 生成缩略图。解不开、不是图片都返回 `Ok(None)`：这种情况按普通文件处理，
/// 不能因为一张坏图让整条消息发不出去。
pub fn make_thumb(path: &Path) -> Result<Option<Thumb>> {
    let img = match image::open(path) {
        Ok(i) => i,
        Err(e) => {
            log::warn!("缩略图跳过 {}：{e}", path.display());
            return Ok(None);
        }
    };

    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return Ok(None);
    }

    // 小图不放大：从"原图长边"和 512 里取小的那个起步
    let base = MAX_SIDE.min(width.max(height));
    let mut side = base;

    loop {
        let scaled = img.thumbnail(side, side);
        let rgb = scaled.to_rgb8();
        for quality in [75u8, 60, 45, 30] {
            let mut buf: Vec<u8> = Vec::new();
            let mut cursor = Cursor::new(&mut buf);
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality);
            if enc.write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .is_err()
            {
                break; // 这个尺寸编不出来，直接缩一档再试
            }
            if buf.len() <= MAX_BYTES {
                log::debug!("缩略图 {}×{} q{quality} → {} 字节", rgb.width(), rgb.height(), buf.len());
                return Ok(Some(Thumb {
                    data: buf,
                    width,
                    height,
                    blurhash: blurhash_of(&rgb),
                }));
            }
        }

        if side <= 96 {
            // 到这一步还压不下去，说明图本身有问题；宁可不给缩略图，也不要塞个 200KB 的"缩略图"
            log::warn!("缩略图放弃：{side}px 仍超过 {MAX_BYTES} 字节");
            return Ok(None);
        }
        side /= 2;
    }
}

/// 从 RGB 图算 blurhash（4×3 分量：够看出"什么颜色、怎么分布"，再细就没意义了）
///
/// 失败不影响缩略图本身——返回空串，界面退化成灰色占位。
fn blurhash_of(rgb: &image::RgbImage) -> String {
    let mut rgba = Vec::with_capacity((rgb.width() * rgb.height() * 4) as usize);
    for px in rgb.pixels() {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    match blurhash::encode(4, 3, rgb.width(), rgb.height(), &rgba) {
        Ok(h) => h,
        Err(e) => {
            log::warn!("blurhash 生成失败：{e}");
            String::new()
        }
    }
}

/// 按扩展名猜 MIME。///
/// 只覆盖常见图片/音视频：手机相册来的基本都在里面。猜不出来就按二进制处理，
/// 不影响收发，只是不会有缩略图。
pub fn guess_mime(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let ext = n.rsplit('.').next().unwrap_or("");
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" | "heif" => "image/heic",
        "bmp" => "image/bmp",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" | "md" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// 校验结果：缩略图必须是能解出来的图片，防止把坏数据当缩略图存进库
pub fn verify_thumb(bytes: &[u8]) -> Result<()> {
    image::load_from_memory(bytes)
        .map(|_| ())
        .map_err(|e| Error::Codec(format!("缩略图不是合法图片：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("czl-thumb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 造一张带渐变的 PNG，避免纯色图压得太小测不出问题
    fn write_png(path: &Path, w: u32, h: u32) {
        let mut buf = image::RgbImage::new(w, h);
        for (x, y, px) in buf.enumerate_pixels_mut() {
            *px = image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8]);
        }
        image::DynamicImage::ImageRgb8(buf).save(path).unwrap();
    }

    #[test]
    fn big_image_is_shrunk_under_limit() {
        let dir = tmpdir("big");
        let src = dir.join("big.png");
        write_png(&src, 2000, 1200);

        let t = make_thumb(&src).unwrap().expect("应该能出缩略图");
        assert!(t.data.len() <= MAX_BYTES, "体积超了：{}", t.data.len());
        assert_eq!((t.width, t.height), (2000, 1200), "要记原图尺寸");

        let thumb = image::load_from_memory(&t.data).unwrap();
        assert!(thumb.width() <= MAX_SIDE && thumb.height() <= MAX_SIDE);
        // 长边应该贴近 512，而不是缩过头
        assert_eq!(thumb.width().max(thumb.height()), MAX_SIDE);
        // blurhash 要能解回去（长度随分量数变化，别硬编码）
        assert!(!t.blurhash.is_empty(), "blurhash 不该为空");
        assert!(
            (20..=80).contains(&t.blurhash.len()),
            "blurhash 长度异常：{} 字符",
            t.blurhash.len()
        );
        assert!(
            blurhash::decode(&t.blurhash, 8, 8, 1.0).is_ok(),
            "生成的 blurhash 解不开：{}",
            t.blurhash
        );
    }

    #[test]
    fn small_image_is_not_upscaled() {
        let dir = tmpdir("small");
        let src = dir.join("small.png");
        write_png(&src, 120, 80);
        let t = make_thumb(&src).unwrap().unwrap();
        let thumb = image::load_from_memory(&t.data).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (120, 80));
    }

    #[test]
    fn non_image_is_skipped_not_fatal() {
        let dir = tmpdir("txt");
        let src = dir.join("a.txt");
        std::fs::write(&src, b"not an image").unwrap();
        assert!(make_thumb(&src).unwrap().is_none());
    }

    #[test]
    fn mime_guessing() {
        assert_eq!(guess_mime("IMG_0001.JPG"), "image/jpeg");
        assert_eq!(guess_mime("a.webp"), "image/webp");
        assert_eq!(guess_mime("noext"), "application/octet-stream");
        assert!(is_thumbable("image/png"));
        assert!(!is_thumbable("image/svg+xml"));
        assert!(!is_thumbable("image/gif"));
        assert!(!is_thumbable("video/mp4"));
    }
}
