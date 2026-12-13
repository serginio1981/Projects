//! Quilt layout: exact tiling, fill orders, pixel origins and validation.

use starkpel_lightfield::{
    PixelOrigin, QuiltError, QuiltLayout, QuiltOrder, QuiltParams, TileRect, MAX_VIEW_COUNT,
};

const ORDERS: [QuiltOrder; 2] = [QuiltOrder::BottomLeft, QuiltOrder::TopLeft];
const ORIGINS: [PixelOrigin; 2] = [PixelOrigin::TopLeft, PixelOrigin::BottomLeft];

fn params(
    columns: u32,
    rows: u32,
    tile: (u32, u32),
    view_count: u32,
    order: QuiltOrder,
) -> QuiltParams {
    QuiltParams {
        columns,
        rows,
        width_px: columns * tile.0,
        height_px: rows * tile.1,
        view_count,
        order,
    }
}

/// `(columns, rows, tile size, view count)`: full grids and grids whose last
/// row is only partly used (or not used at all).
const GRIDS: [(u32, u32, (u32, u32), u32); 9] = [
    (1, 1, (7, 5), 1),
    (4, 2, (6, 4), 8),
    (3, 2, (5, 3), 5),
    (3, 3, (4, 4), 7),
    (5, 1, (3, 9), 3),
    (1, 6, (8, 2), 4),
    (8, 6, (2, 3), 45),
    (4, 4, (3, 2), 9),
    (2, 3, (5, 7), 1),
];

#[test]
fn cells_tile_the_quilt_without_gaps_or_overlaps() {
    for (columns, rows, tile, view_count) in GRIDS {
        for order in ORDERS {
            let layout = QuiltLayout::new(params(columns, rows, tile, view_count, order))
                .expect("valid layout");
            let (width, height) = (layout.params().width_px, layout.params().height_px);
            assert_eq!(layout.tile_width_px(), tile.0);
            assert_eq!(layout.tile_height_px(), tile.1);
            assert_eq!(layout.cell_count(), columns * rows);
            assert_eq!(layout.unused_cell_count(), columns * rows - view_count);
            for origin in ORIGINS {
                // Count how many cells cover each pixel.
                let mut coverage = vec![0_u32; (width * height) as usize];
                for cell in 0..layout.cell_count() {
                    let rect = layout.cell_rect(cell, origin).expect("cell in range");
                    assert_eq!((rect.width, rect.height), tile);
                    assert!(rect.x + rect.width <= width && rect.y + rect.height <= height);
                    for y in rect.y..rect.y + rect.height {
                        for x in rect.x..rect.x + rect.width {
                            coverage[(y * width + x) as usize] += 1;
                        }
                    }
                }
                assert!(
                    coverage.iter().all(|&count| count == 1),
                    "{columns}x{rows} {order:?} {origin:?}: some pixel is not covered exactly once"
                );
                assert_eq!(layout.cell_rect(layout.cell_count(), origin), None);

                // Views are the first cells in fill order; the rest is unused.
                let rects = layout.view_rects(origin);
                assert_eq!(rects.len(), view_count as usize);
                for view in 0..view_count {
                    let rect = layout.view_rect(view, origin).expect("view in range");
                    assert_eq!(rect, rects[view as usize]);
                    assert_eq!(Some(rect), layout.cell_rect(view, origin));
                }
                assert_eq!(layout.view_rect(view_count, origin), None);
                // View rectangles are pairwise disjoint (they are distinct
                // cells of an exact tiling) ...
                for a in 0..rects.len() {
                    for b in a + 1..rects.len() {
                        assert_ne!((rects[a].x, rects[a].y), (rects[b].x, rects[b].y));
                    }
                }
                // ... and cover exactly `view_count` tiles' worth of pixels.
                let covered: u64 = rects
                    .iter()
                    .map(|r| u64::from(r.width) * u64::from(r.height))
                    .sum();
                assert_eq!(
                    covered,
                    u64::from(view_count) * u64::from(tile.0) * u64::from(tile.1)
                );
            }
        }
    }
}

#[test]
fn views_fill_rows_left_to_right_starting_at_the_configured_corner() {
    for (columns, rows, tile, view_count) in GRIDS {
        for order in ORDERS {
            let layout = QuiltLayout::new(params(columns, rows, tile, view_count, order))
                .expect("valid layout");
            let height = layout.params().height_px;
            // Use the origin in which the fill starts at y = 0.
            let natural = match order {
                QuiltOrder::BottomLeft => PixelOrigin::BottomLeft,
                QuiltOrder::TopLeft => PixelOrigin::TopLeft,
            };
            let opposite = match natural {
                PixelOrigin::BottomLeft => PixelOrigin::TopLeft,
                PixelOrigin::TopLeft => PixelOrigin::BottomLeft,
            };
            for view in 0..view_count {
                let rect = layout.view_rect(view, natural).expect("view in range");
                // Row-major from the starting corner.
                assert_eq!(rect.x, (view % columns) * tile.0);
                assert_eq!(rect.y, (view / columns) * tile.1);
                // The other origin only mirrors y.
                let mirrored = layout.view_rect(view, opposite).expect("view in range");
                assert_eq!(
                    mirrored,
                    TileRect {
                        y: height - rect.y - rect.height,
                        ..rect
                    }
                );
            }
        }
    }
}

#[test]
fn starting_corner_is_explicit_in_image_coordinates() {
    // 3 columns x 2 rows, 5 views, tiles of 10 x 4 pixels, rectangles with the
    // origin at the top-left (y down), written out by hand.
    let tile = (10, 4);
    let bottom_left = QuiltLayout::new(params(3, 2, tile, 5, QuiltOrder::BottomLeft))
        .expect("valid layout")
        .view_rects(PixelOrigin::TopLeft);
    let top_left = QuiltLayout::new(params(3, 2, tile, 5, QuiltOrder::TopLeft))
        .expect("valid layout")
        .view_rects(PixelOrigin::TopLeft);
    let rect = |x, y| TileRect {
        x,
        y,
        width: 10,
        height: 4,
    };
    // Bottom-left order: views 0..2 on the lower row (y = 4), 3..4 above.
    assert_eq!(
        bottom_left,
        vec![
            rect(0, 4),
            rect(10, 4),
            rect(20, 4),
            rect(0, 0),
            rect(10, 0)
        ]
    );
    // Top-left order: views 0..2 on the upper row (y = 0), 3..4 below.
    assert_eq!(
        top_left,
        vec![
            rect(0, 0),
            rect(10, 0),
            rect(20, 0),
            rect(0, 4),
            rect(10, 4)
        ]
    );
}

#[test]
fn unused_cells_are_the_last_ones_of_the_last_row() {
    for order in ORDERS {
        // 45 views in an 8 x 6 grid: the sixth row holds 5 views and 3 empty cells.
        let layout = QuiltLayout::new(params(8, 6, (4, 4), 45, order)).expect("valid layout");
        assert_eq!(layout.unused_cell_count(), 3);
        let natural = match order {
            QuiltOrder::BottomLeft => PixelOrigin::BottomLeft,
            QuiltOrder::TopLeft => PixelOrigin::TopLeft,
        };
        let last_view = layout.view_rect(44, natural).expect("view in range");
        assert_eq!((last_view.x, last_view.y), (4 * 4, 5 * 4));
        for (cell, column) in [(45, 5), (46, 6), (47, 7)] {
            assert_eq!(layout.view_rect(cell, natural), None);
            let empty = layout.cell_rect(cell, natural).expect("cell in range");
            assert_eq!((empty.x, empty.y), (column * 4, 5 * 4));
        }
    }
}

#[test]
fn invalid_layouts_are_rejected() {
    let valid = params(4, 2, (16, 16), 8, QuiltOrder::BottomLeft);
    assert!(QuiltLayout::new(valid).is_ok());
    let rejected = |edit: fn(&mut QuiltParams)| {
        let mut params = valid;
        edit(&mut params);
        QuiltLayout::new(params).expect_err("layout must be rejected")
    };

    assert_eq!(
        rejected(|p| p.columns = 0),
        QuiltError::EmptyGrid {
            columns: 0,
            rows: 2
        }
    );
    assert_eq!(
        rejected(|p| p.rows = 0),
        QuiltError::EmptyGrid {
            columns: 4,
            rows: 0
        }
    );
    assert_eq!(
        rejected(|p| {
            p.columns = 1 << 16;
            p.rows = 1 << 16;
        }),
        QuiltError::GridTooLarge {
            columns: 1 << 16,
            rows: 1 << 16
        }
    );
    assert_eq!(
        rejected(|p| p.width_px = 0),
        QuiltError::WidthNotMultipleOfColumns {
            width_px: 0,
            columns: 4
        }
    );
    assert_eq!(
        rejected(|p| p.width_px = 66),
        QuiltError::WidthNotMultipleOfColumns {
            width_px: 66,
            columns: 4
        }
    );
    assert_eq!(
        rejected(|p| p.height_px = 0),
        QuiltError::HeightNotMultipleOfRows {
            height_px: 0,
            rows: 2
        }
    );
    assert_eq!(
        rejected(|p| p.height_px = 33),
        QuiltError::HeightNotMultipleOfRows {
            height_px: 33,
            rows: 2
        }
    );
    assert_eq!(
        rejected(|p| p.view_count = 0),
        QuiltError::ViewCountOutOfRange {
            got: 0,
            max: MAX_VIEW_COUNT
        }
    );
    assert_eq!(
        rejected(|p| p.view_count = 9),
        QuiltError::MoreViewsThanCells {
            view_count: 9,
            cells: 8
        }
    );
    assert_eq!(
        rejected(|p| {
            p.columns = 64;
            p.rows = 32;
            p.width_px = 64;
            p.height_px = 32;
            p.view_count = MAX_VIEW_COUNT + 1;
        }),
        QuiltError::ViewCountOutOfRange {
            got: MAX_VIEW_COUNT + 1,
            max: MAX_VIEW_COUNT
        }
    );
}

#[test]
fn large_quilts_do_not_overflow() {
    // The largest representable quilt: one row of u32::MAX one-pixel columns.
    for order in ORDERS {
        let layout = QuiltLayout::new(QuiltParams {
            columns: u32::MAX,
            rows: 1,
            width_px: u32::MAX,
            height_px: u32::MAX,
            view_count: 2,
            order,
        })
        .expect("valid layout");
        for origin in ORIGINS {
            let last = layout
                .cell_rect(u32::MAX - 1, origin)
                .expect("last cell in range");
            assert_eq!(
                last,
                TileRect {
                    x: u32::MAX - 1,
                    y: 0,
                    width: 1,
                    height: u32::MAX
                }
            );
        }
    }
    // A commonly sized texture with square-ish tiles.
    let layout = QuiltLayout::new(QuiltParams {
        columns: 8,
        rows: 6,
        width_px: 4096,
        height_px: 3072,
        view_count: 48,
        order: QuiltOrder::BottomLeft,
    })
    .expect("valid layout");
    assert_eq!(
        (layout.tile_width_px(), layout.tile_height_px()),
        (512, 512)
    );
    let last = layout
        .view_rect(47, PixelOrigin::BottomLeft)
        .expect("view in range");
    assert_eq!((last.x + last.width, last.y + last.height), (4096, 3072));
}
