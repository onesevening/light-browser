pub const BAR_HEIGHT: i32 = 86;

pub fn chrome_rect(width: i32, height: i32) -> (i32, i32, i32, i32) {
    (0, 0, width.max(0), height.max(0).min(BAR_HEIGHT))
}

pub fn webview_rect(width: i32, height: i32) -> (i32, i32, i32, i32) {
    let bottom = height.max(0);
    (0, BAR_HEIGHT.min(bottom), width.max(0), bottom)
}

#[cfg(test)]
mod tests {
    use super::{chrome_rect, webview_rect, BAR_HEIGHT};

    #[test]
    fn chrome_and_content_fit_even_small_client_areas() {
        for (width, height) in [(0, 0), (120, 40), (300, 180), (1100, 750)] {
            let (left, top, right, bottom) = chrome_rect(width, height);
            assert_eq!((left, top, right, bottom), (0, 0, width, height.min(BAR_HEIGHT)));
            let (left, top, right, bottom) = webview_rect(width, height);
            assert_eq!((left, top, right, bottom), (0, height.min(BAR_HEIGHT), width, height));
        }
    }

    #[test]
    fn webview_occupies_only_the_available_area() {
        assert_eq!(webview_rect(1100, 750), (0, BAR_HEIGHT, 1100, 750));
        assert_eq!(webview_rect(320, 40), (0, 40, 320, 40));
        assert_eq!(webview_rect(0, 0), (0, 0, 0, 0));
    }
}
