use pdfcraft_render::{PageInfo, Tile};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(super) enum Rotation {
    #[default]
    Upright = 0,
    Right = 1,
    Inverted = 2,
    Left = 3,
}

impl Rotation {
    pub(super) fn from_tag(tag: u64) -> Self {
        match tag & 3 {
            1 => Self::Right,
            2 => Self::Inverted,
            3 => Self::Left,
            _ => Self::Upright,
        }
    }

    pub(super) fn clockwise(self) -> Self {
        Self::from_tag(self as u64 + 1)
    }

    pub(super) fn inverse(self) -> Self {
        match self {
            Self::Right => Self::Left,
            Self::Left => Self::Right,
            rotation => rotation,
        }
    }

    pub(super) fn direction(self, [x, y]: [f64; 2]) -> [f64; 2] {
        match self {
            Self::Upright => [x, y],
            Self::Right => [-y, x],
            Self::Inverted => [-x, -y],
            Self::Left => [y, -x],
        }
    }

    pub(super) fn dimensions<T>(self, [w, h]: [T; 2]) -> [T; 2] {
        match self {
            Self::Right | Self::Left => [h, w],
            _ => [w, h],
        }
    }

    pub(super) fn fractions(self, [x, y]: [Option<f32>; 2]) -> [Option<f32>; 2] {
        let flip = |axis: Option<f32>| axis.map(|v| 1. - v);
        match self {
            Self::Upright => [x, y],
            Self::Right => [flip(y), x],
            Self::Inverted => [flip(x), flip(y)],
            Self::Left => [y, flip(x)],
        }
    }

    pub(super) fn point(self, [x, y]: [f32; 2], [width, height]: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Upright => [x, y],
            Self::Right => [height - y, x],
            Self::Inverted => [width - x, height - y],
            Self::Left => [y, width - x],
        }
    }

    pub(super) fn rect(self, [x0, y0, x1, y1]: [f32; 4], page: &PageInfo) -> [f32; 4] {
        let dimensions = [page.width, page.height];
        let a = self.point([x0, y0], dimensions);
        let b = self.point([x1, y1], dimensions);
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[0].max(b[0]),
            a[1].max(b[1]),
        ]
    }

    pub(super) fn tile(self, Tile { x, y, w, h }: Tile, [width, height]: [u32; 2]) -> Tile {
        match self {
            Self::Upright => Tile { x, y, w, h },
            Self::Right => Tile {
                x: height - y - h,
                y: x,
                w: h,
                h: w,
            },
            Self::Inverted => Tile {
                x: width - x - w,
                y: height - y - h,
                w,
                h,
            },
            Self::Left => Tile {
                x: y,
                y: width - x - w,
                w: h,
                h: w,
            },
        }
    }

    pub(super) fn raster(self, image: image::RgbaImage) -> image::RgbaImage {
        match self {
            Self::Upright => image,
            Self::Right => image::imageops::rotate90(&image),
            Self::Inverted => image::imageops::rotate180(&image),
            Self::Left => image::imageops::rotate270(&image),
        }
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_render::Tile;

    use super::Rotation;

    #[test]
    fn inverse_rotation_maps_a_displayed_tile_back_to_the_engine() {
        let tile = Tile {
            x: 512,
            y: 0,
            w: 512,
            h: 128,
        };
        let page = [128, 1200];
        let rotation = Rotation::Right;
        let engine_tile = rotation.inverse().tile(tile, rotation.dimensions(page));
        assert_eq!(
            engine_tile,
            Tile {
                x: 0,
                y: 176,
                w: 128,
                h: 512
            }
        );
        assert_eq!(rotation.tile(engine_tile, page), tile);
    }
}
