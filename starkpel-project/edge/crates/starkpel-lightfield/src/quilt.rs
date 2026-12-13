//! Quilt layout: a single image that tiles all views on a regular grid.
//!
//! The layout is pure integer arithmetic. Which fill order (and which pixel
//! origin) a given display or graphics API expects is a property of that
//! consumer; this module only makes both choices explicit.

use serde::{Deserialize, Serialize};

use crate::error::QuiltError;
use crate::MAX_VIEW_COUNT;

/// Order in which the views fill the grid. Both orders are row-major (left to
/// right inside a row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuiltOrder {
    /// View 0 is the bottom-left cell; rows fill upwards.
    BottomLeft,
    /// View 0 is the top-left cell; rows fill downwards.
    TopLeft,
}

/// Corner of the quilt image where pixel `(0, 0)` is, for the rectangles
/// returned by [`QuiltLayout`]. `x` always grows to the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelOrigin {
    /// `y` grows downwards from the top edge (image / raster convention).
    TopLeft,
    /// `y` grows upwards from the bottom edge (viewport convention of APIs
    /// whose window coordinates start at the bottom).
    BottomLeft,
}

/// Parameters of a quilt. Plain data; validated by [`QuiltLayout::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuiltParams {
    /// Number of cells per row.
    pub columns: u32,
    /// Number of rows.
    pub rows: u32,
    /// Width of the whole quilt, in pixels. Must be a multiple of `columns`.
    pub width_px: u32,
    /// Height of the whole quilt, in pixels. Must be a multiple of `rows`.
    pub height_px: u32,
    /// Number of views stored in the quilt, at most `columns * rows`.
    pub view_count: u32,
    /// Fill order of the views.
    pub order: QuiltOrder,
}

/// Axis-aligned pixel rectangle `[x, x + width) x [y, y + height)`.
///
/// `(x, y)` is the corner closest to the [`PixelOrigin`] the rectangle was
/// requested with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileRect {
    /// Distance from the left edge of the quilt, in pixels.
    pub x: u32,
    /// Distance from the origin edge (top or bottom) of the quilt, in pixels.
    pub y: u32,
    /// Width of the rectangle, in pixels.
    pub width: u32,
    /// Height of the rectangle, in pixels.
    pub height: u32,
}

/// A validated quilt layout.
///
/// All cells have the same size and together they partition the quilt
/// exactly. Views occupy the first `view_count` cells in fill order; the
/// remaining cells, if any, are the last ones in fill order and stay unused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QuiltLayout {
    params: QuiltParams,
    cell_count: u32,
    tile_width_px: u32,
    tile_height_px: u32,
}

impl QuiltLayout {
    /// Validates `params` and builds the layout.
    ///
    /// # Errors
    ///
    /// Fails if the grid is empty or has more than `u32::MAX` cells, if the
    /// quilt size is not a positive multiple of the grid, or if the view
    /// count is zero, exceeds [`MAX_VIEW_COUNT`] or exceeds the cell count.
    pub fn new(params: QuiltParams) -> Result<Self, QuiltError> {
        let QuiltParams {
            columns,
            rows,
            width_px,
            height_px,
            view_count,
            order: _,
        } = params;
        if columns == 0 || rows == 0 {
            return Err(QuiltError::EmptyGrid { columns, rows });
        }
        let Some(cell_count) = columns.checked_mul(rows) else {
            return Err(QuiltError::GridTooLarge { columns, rows });
        };
        if width_px == 0 || width_px % columns != 0 {
            return Err(QuiltError::WidthNotMultipleOfColumns { width_px, columns });
        }
        if height_px == 0 || height_px % rows != 0 {
            return Err(QuiltError::HeightNotMultipleOfRows { height_px, rows });
        }
        if view_count == 0 || view_count > MAX_VIEW_COUNT {
            return Err(QuiltError::ViewCountOutOfRange {
                got: view_count,
                max: MAX_VIEW_COUNT,
            });
        }
        if view_count > cell_count {
            return Err(QuiltError::MoreViewsThanCells {
                view_count,
                cells: cell_count,
            });
        }
        Ok(Self {
            params,
            cell_count,
            tile_width_px: width_px / columns,
            tile_height_px: height_px / rows,
        })
    }

    /// The parameters this layout was built from.
    #[must_use]
    pub fn params(&self) -> &QuiltParams {
        &self.params
    }

    /// Number of views stored in the quilt.
    #[must_use]
    pub fn view_count(&self) -> u32 {
        self.params.view_count
    }

    /// Number of cells in the grid (`columns * rows`).
    #[must_use]
    pub fn cell_count(&self) -> u32 {
        self.cell_count
    }

    /// Number of cells that hold no view (`cell_count - view_count`).
    #[must_use]
    pub fn unused_cell_count(&self) -> u32 {
        self.cell_count - self.params.view_count
    }

    /// Width of every cell, in pixels.
    #[must_use]
    pub fn tile_width_px(&self) -> u32 {
        self.tile_width_px
    }

    /// Height of every cell, in pixels.
    #[must_use]
    pub fn tile_height_px(&self) -> u32 {
        self.tile_height_px
    }

    /// Rectangle of cell `cell_index` (in fill order), or `None` if
    /// `cell_index >= cell_count`.
    #[must_use]
    pub fn cell_rect(&self, cell_index: u32, origin: PixelOrigin) -> Option<TileRect> {
        if cell_index >= self.cell_count {
            return None;
        }
        let column = cell_index % self.params.columns;
        let fill_row = cell_index / self.params.columns;
        // Rows counted from the edge where the pixel origin is.
        let row_from_origin = match (self.params.order, origin) {
            (QuiltOrder::BottomLeft, PixelOrigin::BottomLeft)
            | (QuiltOrder::TopLeft, PixelOrigin::TopLeft) => fill_row,
            (QuiltOrder::BottomLeft, PixelOrigin::TopLeft)
            | (QuiltOrder::TopLeft, PixelOrigin::BottomLeft) => self.params.rows - 1 - fill_row,
        };
        // No overflow: both products are strictly below the quilt size.
        Some(TileRect {
            x: column * self.tile_width_px,
            y: row_from_origin * self.tile_height_px,
            width: self.tile_width_px,
            height: self.tile_height_px,
        })
    }

    /// Rectangle of view `view_index`, or `None` if `view_index >= view_count`.
    #[must_use]
    pub fn view_rect(&self, view_index: u32, origin: PixelOrigin) -> Option<TileRect> {
        if view_index >= self.params.view_count {
            return None;
        }
        self.cell_rect(view_index, origin)
    }

    /// Rectangles of all views, ordered by view index.
    #[must_use]
    pub fn view_rects(&self, origin: PixelOrigin) -> Vec<TileRect> {
        (0..self.params.view_count)
            .filter_map(|index| self.view_rect(index, origin))
            .collect()
    }
}
