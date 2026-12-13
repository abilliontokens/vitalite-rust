//! A boat's footprint on the water (`BoatHull`): which cells of the sea a hull at a pose lies on, whether they are water the
//! rule allows, the tiles under it, and the moves between poses. Every integer is Java's `int`, wrapping where the pose
//! is extreme, and every double is computed in Java's order.

use std::cell::RefCell;
use std::collections::HashSet;

use super::jmath::{self, ANGLE_MASK, TURN};
use super::{HullRule, JavaError, SeaLookup};

/// `BoatHull.CELL`: fine units along a sub-cell's side.
pub(super) const CELL: i32 = 32;
const CELL_SHIFT: i32 = 5;
pub(super) const TILE_SHIFT: i32 = 7;
const HALF_CELL: i32 = CELL / 2;
const SAMPLE: i32 = 64;
const BOW_DEPTH: i32 = 128;
const FOOTPRINT_CELLS: usize = 4;
const ILLEGAL_ARGUMENT: &str = "java.lang.IllegalArgumentException";

/// `SeaView`: what a hull asks of the sea, the map itself or a search's grid over it.
pub(super) trait SeaView {
    /// Whether every sub-cell of the tile is water.
    fn full_water(&self, x: i32, y: i32) -> bool;
    /// Whether walking is blocked on the tile.
    fn walk_blocked(&self, x: i32, y: i32) -> bool;
    /// Whether the sub-cell under a fine position is water.
    fn water_at(&self, fine_x: i32, fine_y: i32) -> bool;
}

/// The sea map itself as a view of it (`SeaMap` implements `SeaView`).
pub(super) struct Direct<'a, S: SeaLookup>(pub(super) &'a S);

impl<S: SeaLookup> SeaView for Direct<'_, S> {
    fn full_water(&self, x: i32, y: i32) -> bool {
        self.0.cells(x, y) == ALL_CELLS
    }

    fn walk_blocked(&self, x: i32, y: i32) -> bool {
        self.0.info(x, y) & WALK_BLOCKED != 0
    }

    fn water_at(&self, fine_x: i32, fine_y: i32) -> bool {
        water_at_cells(self.0.cells(fine_x >> 7, fine_y >> 7), fine_x, fine_y)
    }
}

/// `SeaMap.ALL_CELLS`: the cell mask of a tile that is all water.
pub(super) const ALL_CELLS: u16 = 0xFFFF;
/// `SeaMap.WALK_BLOCKED`: the info bit of a tile walking is blocked on.
pub(super) const WALK_BLOCKED: u8 = 0x10;
/// `SeaMap.FAMILY_MASK`: the info bits of the water family.
pub(super) const FAMILY_MASK: u8 = 0xF;

/// The cell of a fine position within its tile's mask: bit `row * 4 + column`.
pub(super) fn water_at_cells(cells: u16, fine_x: i32, fine_y: i32) -> bool {
    let column = (fine_x >> CELL_SHIFT) & 3;
    let row = (fine_y >> CELL_SHIFT) & 3;
    u32::from(cells) & (1 << (row * 4 + column)) != 0
}

/// The footprints worked out for one rule, by angle, for pivots on a cell's corner (`BoatHull.Footprints`).
struct Aligned {
    rule: Option<HullRule>,
    by_angle: Vec<Option<Box<[i32]>>>,
}

/// A hull: its half widths, and what it has worked out of its own footprints.
pub(super) struct Hull {
    across: i32,
    along: i32,
    aligned: RefCell<Aligned>,
    scratch: RefCell<Vec<i32>>,
}

impl Hull {
    /// `new BoatHull(halfAcross, halfAlong)`: both must be positive.
    pub(super) fn new(across: i32, along: i32) -> Result<Hull, JavaError> {
        for (value, name) in [(across, "halfAcross"), (along, "halfAlong")] {
            if value <= 0 {
                return Err(JavaError::new(
                    ILLEGAL_ARGUMENT,
                    format!("{name} must be positive"),
                ));
            }
        }
        Ok(Hull {
            across,
            along,
            aligned: RefCell::new(Aligned {
                rule: None,
                by_angle: Vec::new(),
            }),
            scratch: RefCell::new(Vec::new()),
        })
    }

    pub(super) fn across(&self) -> i32 {
        self.across
    }

    pub(super) fn along(&self) -> i32 {
        self.along
    }

    /// `BoatHull.clearanceToFit`: the least clearance a pivot's tile can have for the hull to fit at any pose on it.
    pub(super) fn clearance_to_fit(&self) -> i32 {
        let reach = jmath::hypot(f64::from(self.across), f64::from(self.along)).ceil() as i32;
        (reach.wrapping_add(64) >> TILE_SHIFT).wrapping_add(1)
    }

    /// `BoatHull.fits`: whether every cell of the hull the rule tests is water the rule allows.
    pub(super) fn fits<V: SeaView>(
        &self,
        sea: &V,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
        rule: &HullRule,
    ) -> bool {
        let angle = angle & ANGLE_MASK;
        let offset_x = fine_x & (CELL - 1);
        let offset_y = fine_y & (CELL - 1);
        let cell_x = fine_x >> CELL_SHIFT;
        let cell_y = fine_y >> CELL_SHIFT;
        if (offset_x | offset_y) == 0 {
            let mut aligned = self.aligned.borrow_mut();
            if aligned.rule != Some(*rule) {
                aligned.rule = Some(*rule);
                aligned.by_angle = vec![None; TURN as usize];
            }
            let slot = &mut aligned.by_angle[angle as usize];
            let footprint = slot.get_or_insert_with(|| {
                let mut cells = Vec::new();
                footprint(self.across, self.along, 0, 0, angle, rule, &mut cells);
                cells.into_boxed_slice()
            });
            fits_footprint(sea, cell_x, cell_y, footprint, rule)
        } else {
            let mut scratch = self.scratch.borrow_mut();
            scratch.clear();
            footprint(
                self.across,
                self.along,
                offset_x,
                offset_y,
                angle,
                rule,
                &mut scratch,
            );
            fits_footprint(sea, cell_x, cell_y, &scratch, rule)
        }
    }

    /// `BoatHull.offences`: how many cells the rule tests are not water it allows, 0 when the hull fits.
    pub(super) fn offences<V: SeaView>(
        &self,
        sea: &V,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
        rule: &HullRule,
    ) -> i32 {
        self.offenders(sea, fine_x, fine_y, angle, rule, None)
    }

    /// `BoatHull.offendingCells`: the cells (in units of 32 fine) that are not water the rule allows, nearest the stern
    /// first.
    pub(super) fn offending_cells<V: SeaView>(
        &self,
        sea: &V,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
        rule: &HullRule,
    ) -> Vec<(i32, i32)> {
        let mut cells = Vec::new();
        self.offenders(sea, fine_x, fine_y, angle, rule, Some(&mut cells));
        cells
    }

    fn offenders<V: SeaView>(
        &self,
        sea: &V,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
        rule: &HullRule,
        mut into: Option<&mut Vec<(i32, i32)>>,
    ) -> i32 {
        let angle = angle & ANGLE_MASK;
        let across = 1.max(self.across.wrapping_sub(rule.inset));
        let along = 1.max(self.along.wrapping_sub(rule.inset));
        let (sin, cos) = (jmath::sin(angle), jmath::cos(angle));
        let reach_x = (sin.abs() * f64::from(along) + cos.abs() * f64::from(across)).ceil() as i32;
        let reach_y = (cos.abs() * f64::from(along) + sin.abs() * f64::from(across)).ceil() as i32;
        let nearest_along = if rule.whole_rectangle {
            along.wrapping_neg()
        } else {
            along.wrapping_sub(BOW_DEPTH)
        };
        let first_y = fine_y.wrapping_sub(reach_y) >> CELL_SHIFT;
        let last_y = fine_y.wrapping_add(reach_y) >> CELL_SHIFT;
        let first_x = fine_x.wrapping_sub(reach_x) >> CELL_SHIFT;
        let last_x = fine_x.wrapping_add(reach_x) >> CELL_SHIFT;
        let mut count = 0;
        let mut cell_y = first_y;
        while cell_y <= last_y {
            let mut cell_x = first_x;
            while cell_x <= last_x {
                let centre_x = (cell_x << CELL_SHIFT).wrapping_add(HALF_CELL);
                let centre_y = (cell_y << CELL_SHIFT).wrapping_add(HALF_CELL);
                let rx = f64::from(centre_x.wrapping_sub(fine_x));
                let ry = f64::from(centre_y.wrapping_sub(fine_y));
                let cell_along = -rx * sin - ry * cos;
                let cell_across = rx * cos - ry * sin;
                if cell_along >= f64::from(nearest_along)
                    && cell_along <= f64::from(along)
                    && cell_across.abs() <= f64::from(across)
                    && !clear(sea, centre_x, centre_y, rule)
                {
                    count += 1;
                    if let Some(cells) = into.as_deref_mut() {
                        cells.push((cell_x, cell_y));
                    }
                }
                cell_x += 1;
            }
            cell_y += 1;
        }
        count
    }

    /// `BoatHull.sweptFits`: whether the hull fits at every sample of the move, 64 fine units apart, turning along the
    /// shortest arc.
    pub(super) fn swept_fits<V: SeaView>(
        &self,
        sea: &V,
        from: (i32, i32, i32),
        to: (i32, i32, i32),
        rule: &HullRule,
    ) -> bool {
        let dx = to.0.wrapping_sub(from.0);
        let dy = to.1.wrapping_sub(from.1);
        let arc = shortest_arc(from.2, to.2);
        let reach = dx.wrapping_abs().max(dy.wrapping_abs());
        let samples = 1.max(
            (reach.wrapping_add(SAMPLE - 1).wrapping_div(SAMPLE)).max(
                arc.wrapping_abs()
                    .wrapping_add(SAMPLE - 1)
                    .wrapping_div(SAMPLE),
            ),
        );
        for i in 1..=samples {
            let x = from
                .0
                .wrapping_add(dx.wrapping_mul(i).wrapping_div(samples));
            let y = from
                .1
                .wrapping_add(dy.wrapping_mul(i).wrapping_div(samples));
            let angle = from
                .2
                .wrapping_add(arc.wrapping_mul(i).wrapping_div(samples));
            if !self.fits(sea, x, y, angle, rule) {
                return false;
            }
        }
        true
    }

    /// `BoatHull.tiles`: the ground tiles any cell of the hull lies on, nearest the stern first, each once.
    pub(super) fn tiles(&self, fine_x: i32, fine_y: i32, angle: i32) -> Vec<(i32, i32)> {
        let angle = angle & ANGLE_MASK;
        let (sin, cos) = (jmath::sin(angle), jmath::cos(angle));
        let (along, across) = (f64::from(self.along), f64::from(self.across));
        let reach_x = (sin.abs() * along + cos.abs() * across).ceil() as i32;
        let reach_y = (cos.abs() * along + sin.abs() * across).ceil() as i32;
        let mut seen = HashSet::new();
        let mut tiles = Vec::new();
        let first_y = fine_y.wrapping_sub(reach_y) >> CELL_SHIFT;
        let last_y = fine_y.wrapping_add(reach_y) >> CELL_SHIFT;
        let first_x = fine_x.wrapping_sub(reach_x) >> CELL_SHIFT;
        let last_x = fine_x.wrapping_add(reach_x) >> CELL_SHIFT;
        let mut cell_y = first_y;
        while cell_y <= last_y {
            let mut cell_x = first_x;
            while cell_x <= last_x {
                let rx = f64::from(
                    (cell_x << CELL_SHIFT)
                        .wrapping_add(HALF_CELL)
                        .wrapping_sub(fine_x),
                );
                let ry = f64::from(
                    (cell_y << CELL_SHIFT)
                        .wrapping_add(HALF_CELL)
                        .wrapping_sub(fine_y),
                );
                let along_cell = -rx * sin - ry * cos;
                let across_cell = rx * cos - ry * sin;
                if along_cell.abs() <= along && across_cell.abs() <= across {
                    let tile = (
                        cell_x >> (TILE_SHIFT - CELL_SHIFT),
                        cell_y >> (TILE_SHIFT - CELL_SHIFT),
                    );
                    if seen.insert(tile) {
                        tiles.push(tile);
                    }
                }
                cell_x += 1;
            }
            cell_y += 1;
        }
        tiles
    }
}

/// `Compass.shortestArc`: the signed shortest turn from one angle to another.
pub(super) fn shortest_arc(from: i32, to: i32) -> i32 {
    let arc = to.wrapping_sub(from) & ANGLE_MASK;
    if arc > TURN / 2 { -(TURN - arc) } else { arc }
}

/// The cells the rule tests for a pivot at an offset within its cell, as cell steps from the pivot's cell after the
/// bounding box's first and last steps along x and y (`BoatHull.footprint`).
fn footprint(
    half_across: i32,
    half_along: i32,
    offset_x: i32,
    offset_y: i32,
    angle: i32,
    rule: &HullRule,
    cells: &mut Vec<i32>,
) {
    let across = 1.max(half_across.wrapping_sub(rule.inset));
    let along = 1.max(half_along.wrapping_sub(rule.inset));
    let (sin, cos) = (jmath::sin(angle), jmath::cos(angle));
    let reach_x = (sin.abs() * f64::from(along) + cos.abs() * f64::from(across)).ceil() as i32;
    let reach_y = (cos.abs() * f64::from(along) + sin.abs() * f64::from(across)).ceil() as i32;
    let first_cell_x = offset_x.wrapping_sub(reach_x) >> CELL_SHIFT;
    let last_cell_x = offset_x.wrapping_add(reach_x) >> CELL_SHIFT;
    let first_cell_y = offset_y.wrapping_sub(reach_y) >> CELL_SHIFT;
    let last_cell_y = offset_y.wrapping_add(reach_y) >> CELL_SHIFT;
    cells.extend([first_cell_x, last_cell_x, first_cell_y, last_cell_y]);
    let nearest_along = if rule.whole_rectangle {
        along.wrapping_neg()
    } else {
        along.wrapping_sub(BOW_DEPTH)
    };
    for cell_y in first_cell_y..=last_cell_y {
        for cell_x in first_cell_x..=last_cell_x {
            let rx = f64::from(
                (cell_x << CELL_SHIFT)
                    .wrapping_add(HALF_CELL)
                    .wrapping_sub(offset_x),
            );
            let ry = f64::from(
                (cell_y << CELL_SHIFT)
                    .wrapping_add(HALF_CELL)
                    .wrapping_sub(offset_y),
            );
            let cell_along = -rx * sin - ry * cos;
            let cell_across = rx * cos - ry * sin;
            if cell_along < f64::from(nearest_along)
                || cell_along > f64::from(along)
                || cell_across.abs() > f64::from(across)
            {
                continue;
            }
            cells.push(cell_x);
            cells.push(cell_y);
        }
    }
}

/// The test of `BoatHull.fits` over a footprint: the bounding box's tiles all open water, or every cell clear.
fn fits_footprint<V: SeaView>(
    sea: &V,
    cell_x: i32,
    cell_y: i32,
    footprint: &[i32],
    rule: &HullRule,
) -> bool {
    let cells_per_tile = TILE_SHIFT - CELL_SHIFT;
    if open_water(
        sea,
        cell_x.wrapping_add(footprint[0]) >> cells_per_tile,
        cell_y.wrapping_add(footprint[2]) >> cells_per_tile,
        cell_x.wrapping_add(footprint[1]) >> cells_per_tile,
        cell_y.wrapping_add(footprint[3]) >> cells_per_tile,
        rule,
    ) {
        return true;
    }
    footprint[FOOTPRINT_CELLS..]
        .as_chunks::<2>()
        .0
        .iter()
        .all(|cell| {
            clear(
                sea,
                (cell_x.wrapping_add(cell[0]) << CELL_SHIFT).wrapping_add(HALF_CELL),
                (cell_y.wrapping_add(cell[1]) << CELL_SHIFT).wrapping_add(HALF_CELL),
                rule,
            )
        })
}

/// Whether every tile the hull's bounding box touches is water right across and nothing the rule stops at.
fn open_water<V: SeaView>(
    sea: &V,
    first_tile_x: i32,
    first_tile_y: i32,
    last_tile_x: i32,
    last_tile_y: i32,
    rule: &HullRule,
) -> bool {
    let mut tile_y = first_tile_y;
    while tile_y <= last_tile_y {
        let mut tile_x = first_tile_x;
        while tile_x <= last_tile_x {
            if !sea.full_water(tile_x, tile_y)
                || rule.walk_blocked_blocks && sea.walk_blocked(tile_x, tile_y)
            {
                return false;
            }
            tile_x += 1;
        }
        tile_y += 1;
    }
    true
}

/// Whether the cell at a fine position is water the rule allows.
fn clear<V: SeaView>(sea: &V, fine_x: i32, fine_y: i32, rule: &HullRule) -> bool {
    let tile_x = fine_x >> TILE_SHIFT;
    let tile_y = fine_y >> TILE_SHIFT;
    let water = if rule.sub_cells {
        sea.water_at(fine_x, fine_y)
    } else {
        sea.full_water(tile_x, tile_y)
    };
    water && (!rule.walk_blocked_blocks || !sea.walk_blocked(tile_x, tile_y))
}
