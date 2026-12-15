//! What a window draws: a bounded list of filled rectangles.

use crate::error::{GpuError, refuse};

/// The most a rectangle's edge, or its far corner, may reach, in logical pixels.
const MAX_EXTENT: f32 = 16_384.0;

/// A filled rectangle, in logical pixels from the window's top-left corner.
///
/// A `Rect` is plain data: [`Scene::new`] checks every one it takes.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::Rect;
/// let rect = Rect::new(10.0, 20.0, 100.0, 50.0, 0x00ff_8800);
/// assert_eq!(rect.rgb, 0x00ff_8800);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
    /// Fill colour as `0xRRGGBB`.
    pub rgb: u32,
}

impl Rect {
    /// A rectangle at `x`, `y` of `width` by `height`, filled with `rgb`.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::Rect;
    /// let rect = Rect::new(0.0, 0.0, 32.0, 16.0, 0x00ff_ffff);
    /// assert_eq!((rect.width, rect.height), (32.0, 16.0));
    /// ```
    #[must_use]
    pub const fn new(x: f32, y: f32, width: f32, height: f32, rgb: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
            rgb,
        }
    }

    /// Whether every edge is finite and non-negative, the far corner stays inside
    /// the extent and the colour fits 24 bits.
    fn is_drawable(&self) -> bool {
        let edge = |value: f32| value.is_finite() && (0.0..=MAX_EXTENT).contains(&value);
        // The far corner sums in f64: an f32 sum rounds a width under one ulp of
        // the extent back onto it, and the rectangle would pass the bound.
        let corner =
            |start: f32, length: f32| f64::from(start) + f64::from(length) <= f64::from(MAX_EXTENT);
        edge(self.x)
            && edge(self.y)
            && edge(self.width)
            && edge(self.height)
            && corner(self.x, self.width)
            && corner(self.y, self.height)
            && self.rgb <= 0x00ff_ffff
    }
}

/// A checked list of rectangles, drawn in order, the last on top.
///
/// # Examples
///
/// ```
/// use lgwks_gpu::{Rect, Scene};
/// # fn run() -> Result<(), lgwks_gpu::GpuError> {
/// let scene = Scene::new(vec![Rect::new(0.0, 0.0, 64.0, 64.0, 0x0033_66cc)])?;
/// assert_eq!(scene.rects().len(), 1);
/// assert!(Scene::new(vec![Rect::new(0.0, 0.0, f32::NAN, 1.0, 0)]).is_err());
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// The rectangles, bottom first.
    rects: Vec<Rect>,
}

impl Scene {
    /// The most rectangles one scene holds.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::Scene;
    /// assert_eq!(Scene::MAX_RECTS, 4096);
    /// ```
    pub const MAX_RECTS: usize = 4096;

    /// A scene of `rects`.
    ///
    /// # Errors
    ///
    /// [`GpuError::TooManyRects`] past [`Scene::MAX_RECTS`], and [`GpuError::Rect`]
    /// for the first rectangle that is not drawable.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::{GpuError, Rect, Scene};
    /// let bad = Rect::new(0.0, 0.0, -1.0, 1.0, 0);
    /// assert_eq!(Scene::new(vec![bad]), Err(GpuError::Rect { index: 0 }));
    /// ```
    pub fn new(rects: Vec<Rect>) -> Result<Self, GpuError> {
        if rects.len() > Self::MAX_RECTS {
            return refuse(GpuError::TooManyRects {
                len: rects.len(),
                max: Self::MAX_RECTS,
            });
        }
        if let Some(index) = rects.iter().position(|rect| !rect.is_drawable()) {
            return refuse(GpuError::Rect { index });
        }
        Ok(Self { rects })
    }

    /// The rectangles, bottom first.
    ///
    /// # Examples
    ///
    /// ```
    /// use lgwks_gpu::Scene;
    /// # fn run() -> Result<(), lgwks_gpu::GpuError> {
    /// assert!(Scene::new(Vec::new())?.rects().is_empty());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }
}
