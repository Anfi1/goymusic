use iced::widget::image::Handle;
use image::imageops::{self, FilterType};
use image::RgbaImage;

const BLUR_PER_OFFSET: f32 = 0.025;
const MAX_BLUR_SIGMA: f32 = 6.5;
const MIN_BLUR_SIGMA_TEX: f32 = 0.05;
// Радиус задан относительно ширины обложки, для сильного размытия хватает меньшей текстуры.
const LEVEL_SPECS: [(f32, u32); 12] = [
    (0.0025, 224),
    (0.0033, 208),
    (0.0043, 192),
    (0.0056, 160),
    (0.0073, 144),
    (0.0095, 128),
    (0.0124, 112),
    (0.0161, 96),
    (0.0209, 80),
    (0.0272, 80),
    (0.0340, 64),
    (0.0435, 64),
];

#[derive(Clone, Debug)]
pub(crate) struct AlbumBlur {
    levels: Vec<Handle>,
}

impl AlbumBlur {
    pub fn render(cover: Handle) -> Option<Self> {
        let Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } = cover
        else {
            return None;
        };
        if width == 0 || height == 0 {
            return None;
        }
        let expected_len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if pixels.len() != expected_len {
            return None;
        }

        let src = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, pixels)?;
        let side = width.min(height);
        let crop_x = (width - side) / 2;
        let crop_y = (height - side) / 2;
        let cropped = imageops::crop_imm(&src, crop_x, crop_y, side, side);

        let base_size = side.min(LEVEL_SPECS[0].1);
        let base: RgbaImage = if side > base_size {
            imageops::resize(&*cropped, base_size, base_size, FilterType::Triangle)
        } else {
            cropped.to_image()
        };

        let mut levels = Vec::with_capacity(LEVEL_SPECS.len());
        let mut cached: Option<(u32, RgbaImage)> = None;

        for &(norm_sigma, max_size) in &LEVEL_SPECS {
            let target_size = side.min(max_size);
            let source: &RgbaImage = if target_size == base_size {
                &base
            } else {
                let needs_resize = match &cached {
                    Some((cached_size, _)) => *cached_size != target_size,
                    None => true,
                };
                if needs_resize {
                    let resized =
                        imageops::resize(&base, target_size, target_size, FilterType::Triangle);
                    cached = Some((target_size, resized));
                }
                &cached.as_ref()?.1
            };

            let sigma_tex = norm_sigma * target_size as f32;
            let data = if sigma_tex >= MIN_BLUR_SIGMA_TEX {
                imageops::blur(source, sigma_tex).into_raw()
            } else {
                source.as_raw().clone()
            };
            levels.push(Handle::from_rgba(target_size, target_size, data));
        }

        Some(Self { levels })
    }

    pub fn sample(&self, offset: f32, display_size: f32) -> Option<&Handle> {
        if self.levels.is_empty()
            || !offset.is_finite()
            || !display_size.is_finite()
            || offset <= 0.0
            || display_size <= 0.0
        {
            return None;
        }

        let sigma_css = (offset * BLUR_PER_OFFSET).min(MAX_BLUR_SIGMA);
        let target_norm = sigma_css / display_size;
        if target_norm < LEVEL_SPECS[0].0 * 0.5 {
            return None;
        }
        let index = LEVEL_SPECS.iter().position(|&(sigma, _)| sigma >= target_norm)
            .unwrap_or(LEVEL_SPECS.len() - 1);
        let previous = index.saturating_sub(1);
        let midpoint = (LEVEL_SPECS[index].0 + LEVEL_SPECS[previous].0) / 2.0;
        self.levels.get(if target_norm < midpoint { previous } else { index })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_guards_invalid_and_bounds_memory() {
        assert!(AlbumBlur::render(Handle::from_rgba(0, 16, Vec::new())).is_none());
        assert!(AlbumBlur::render(Handle::from_rgba(16, 0, Vec::new())).is_none());
        assert!(AlbumBlur::render(Handle::from_rgba(4, 4, vec![0; 12])).is_none());

        let (width, height) = (320u32, 240u32);
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let checker = if ((x / 16) + (y / 16)) % 2 == 0 {
                    240
                } else {
                    20
                };
                pixels[idx] = checker;
                pixels[idx + 1] = 128;
                pixels[idx + 2] = 255 - checker;
                pixels[idx + 3] = 255;
            }
        }

        let blur = AlbumBlur::render(Handle::from_rgba(width, height, pixels)).unwrap();
        assert_eq!(blur.levels.len(), LEVEL_SPECS.len());
        assert!((8..=12).contains(&blur.levels.len()));

        let mut total_bytes = 0usize;
        for (handle, &(_, max_size)) in blur.levels.iter().zip(LEVEL_SPECS.iter()) {
            let Handle::Rgba {
                width: w,
                height: h,
                pixels: data,
                ..
            } = handle
            else {
                panic!("expected rgba handle");
            };
            let raw: &[u8] = data.as_ref();
            assert_eq!(*w, *h);
            assert_eq!(*w, max_size);
            assert_eq!(raw.len(), (*w as usize) * (*h as usize) * 4);
            total_bytes += raw.len();
        }
        assert!(total_bytes <= 1_800_000);
    }

    #[test]
    fn sample_respects_thresholds_monotonicity_and_scale() {
        let pixels = vec![180u8; 200 * 200 * 4];
        let blur = AlbumBlur::render(Handle::from_rgba(200, 200, pixels)).unwrap();

        assert!(blur.sample(0.0, 200.0).is_none());
        assert!(blur.sample(-12.0, 200.0).is_none());
        assert!(blur.sample(4.0, 200.0).is_none());
        assert!(blur.sample(f32::NAN, 200.0).is_none());
        assert!(blur.sample(f32::INFINITY, 200.0).is_none());
        assert!(blur.sample(120.0, 0.0).is_none());
        assert!(blur.sample(120.0, -200.0).is_none());
        assert!(blur.sample(120.0, f32::NAN).is_none());

        let level_index = |offset: f32, display_size: f32| -> usize {
            let sampled = blur.sample(offset, display_size).unwrap();
            blur.levels
                .iter()
                .position(|level| std::ptr::eq(level, sampled))
                .unwrap()
        };

        let mut prev = 0usize;
        for offset in [16.0, 32.0, 64.0, 120.0, 180.0, 260.0] {
            let idx = level_index(offset, 200.0);
            assert!(idx >= prev);
            prev = idx;
        }

        assert_eq!(level_index(260.0, 200.0), level_index(500.0, 200.0));
        assert!(level_index(260.0, 150.0) > level_index(260.0, 240.0));
        assert_eq!(level_index(260.0, 150.0), LEVEL_SPECS.len() - 1);
    }
}
