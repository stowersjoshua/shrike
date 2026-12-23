//! Parameters of requests about files.

closed_enum! {
    /// Width (`W`) or height (`H`) in pixels.
    pub enum PreviewSize {
        W44 = "w44",
        W100 = "w100",
        W200 = "w200",
        W300 = "w300",
        W400 = "w400",
        H400 = "h400",
    }
}
