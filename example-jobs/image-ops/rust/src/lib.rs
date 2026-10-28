//! Image operations shared by the WASI command and native tests.

pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_OPERATIONS: usize = 64;

/// Row-major RGBA8 pixels with straight alpha and no row padding.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub enum Operation {
    Grayscale,
    Invert,
    Brightness(i16),
    FlipHorizontal,
}

/// Apply operations in order, preserving alpha and image dimensions.
pub fn process(
    mut input: Image,
    operations: Vec<Operation>,
) -> Result<Image, String> {
    validate(&input)?;
    if operations.len() > MAX_OPERATIONS {
        return Err("At most 64 operations are supported".into());
    }

    for operation in operations {
        match operation {
            Operation::Grayscale => grayscale(&mut input.pixels),
            Operation::Invert => invert(&mut input.pixels),
            Operation::Brightness(amount) => {
                brightness(&mut input.pixels, amount);
            }
            Operation::FlipHorizontal => flip_horizontal(&mut input),
        }
    }

    Ok(input)
}

fn validate(image: &Image) -> Result<(), String> {
    if image.width == 0 || image.height == 0 {
        return Err("Image dimensions must be positive".into());
    }

    // Use u64 so malformed dimensions cannot overflow on a wasm32 target.
    let expected = u64::from(image.width)
        .checked_mul(u64::from(image.height))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("Image dimensions overflow the RGBA byte count")?;

    if expected > MAX_IMAGE_BYTES as u64 {
        return Err("Image exceeds the 64 MiB pixel limit".into());
    }
    if expected != image.pixels.len() as u64 {
        return Err("Pixel length must equal width * height * 4".into());
    }

    Ok(())
}

fn grayscale(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        // Approximate Rec. 601 luma on encoded RGB, not linear-light color.
        let gray = (299 * u32::from(pixel[0])
            + 587 * u32::from(pixel[1])
            + 114 * u32::from(pixel[2])
            + 500)
            / 1000;
        pixel[..3].fill(gray as u8);
    }
}

fn invert(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        for channel in &mut pixel[..3] {
            *channel = 255 - *channel;
        }
    }
}

fn brightness(pixels: &mut [u8], amount: i16) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        for channel in &mut pixel[..3] {
            *channel =
                (i32::from(*channel) + i32::from(amount)).clamp(0, 255) as u8;
        }
    }
}

fn flip_horizontal(image: &mut Image) {
    let row_bytes = image.width as usize * 4;
    for row in image.pixels.chunks_exact_mut(row_bytes) {
        for x in 0..image.width as usize / 2 {
            let left = x * 4;
            let right = (image.width as usize - 1 - x) * 4;
            for channel in 0..4 {
                row.swap(left + channel, right + channel);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixels: &[u8]) -> Image {
        Image {
            width,
            height,
            pixels: pixels.to_vec(),
        }
    }

    #[test]
    fn grayscale_preserves_alpha() {
        let result =
            process(image(1, 1, &[255, 0, 0, 77]), vec![Operation::Grayscale])
                .unwrap();
        assert_eq!(result.pixels, [76, 76, 76, 77]);
    }

    #[test]
    fn invert_preserves_alpha() {
        let result =
            process(image(1, 1, &[0, 127, 255, 42]), vec![Operation::Invert])
                .unwrap();
        assert_eq!(result.pixels, [255, 128, 0, 42]);
    }

    #[test]
    fn brightness_clamps_both_directions_and_extreme_amounts() {
        for (amount, expected) in [
            (20, [20, 120, 255, 77]),
            (-20, [0, 80, 230, 77]),
            (i16::MAX, [255, 255, 255, 77]),
            (i16::MIN, [0, 0, 0, 77]),
        ] {
            let result = process(
                image(1, 1, &[0, 100, 250, 77]),
                vec![Operation::Brightness(amount)],
            )
            .unwrap();
            assert_eq!(result.pixels, expected);
        }
    }

    #[test]
    fn flip_keeps_rows_and_odd_center_pixels_intact() {
        let input = image(
            3,
            2,
            &[
                1, 2, 3, 10, 4, 5, 6, 20, 7, 8, 9, 30, 11, 12, 13, 40, 14, 15,
                16, 50, 17, 18, 19, 60,
            ],
        );
        let result = process(input, vec![Operation::FlipHorizontal]).unwrap();
        assert_eq!(
            result.pixels,
            [
                7, 8, 9, 30, 4, 5, 6, 20, 1, 2, 3, 10, 17, 18, 19, 60, 14, 15,
                16, 50, 11, 12, 13, 40,
            ],
        );
        assert_eq!((result.width, result.height), (3, 2));
    }

    #[test]
    fn operations_run_in_order_and_empty_pipeline_is_identity() {
        let input = || image(1, 1, &[10, 20, 30, 40]);
        let result = process(
            input(),
            vec![Operation::Invert, Operation::Brightness(10)],
        )
        .unwrap();
        assert_eq!(result.pixels, [255, 245, 235, 40]);
        assert_eq!(process(input(), vec![]).unwrap().pixels, input().pixels,);
    }

    #[test]
    fn malformed_and_oversized_images_return_errors() {
        for input in [
            image(0, 1, &[]),
            image(1, 0, &[]),
            image(1, 1, &[1, 2, 3]),
            image(1, 1, &[0; 8]),
            image(u32::MAX, u32::MAX, &[]),
            image(4097, 4096, &[]),
        ] {
            assert!(process(input, vec![]).is_err());
        }
        let operations = (0..65).map(|_| Operation::Invert).collect();
        assert!(process(image(1, 1, &[0; 4]), operations,).is_err());
    }
}
