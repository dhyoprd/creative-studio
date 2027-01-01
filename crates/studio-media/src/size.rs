//! How large a picture comes out that is to fit somewhere.

/// The largest size within `max` that keeps `width`:`height`, never larger
/// than the source.
pub(crate) fn fit(width: u32, height: u32, max: Option<(u32, u32)>) -> (u32, u32) {
    let Some((max_w, max_h)) = max else {
        return (width, height);
    };
    let (w, h) = (i64::from(width), i64::from(height));
    let (mw, mh) = (i64::from(max_w).max(1), i64::from(max_h).max(1));
    if w <= mw && h <= mh {
        return (width, height);
    }
    // Width-limited when w/h >= mw/mh; round the other side to nearest.
    let (out_w, out_h) = if w * mh >= h * mw {
        (mw, ((h * mw * 2 + w) / (w * 2)).max(1))
    } else {
        (((w * mh * 2 + h) / (h * 2)).max(1), mh)
    };
    // Both are at most the source's size.
    (out_w as u32, out_h as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fits_within_the_bounds_in_its_own_shape() {
        assert_eq!(fit(64, 48, None), (64, 48));
        assert_eq!(fit(64, 48, Some((100, 100))), (64, 48));
        assert_eq!(fit(64, 48, Some((32, 32))), (32, 24));
        assert_eq!(fit(1920, 1080, Some((1280, 1280))), (1280, 720));
        assert_eq!(fit(1080, 1920, Some((1280, 1280))), (720, 1280));
        assert_eq!(fit(1000, 1, Some((10, 10))), (10, 1));
    }
}
