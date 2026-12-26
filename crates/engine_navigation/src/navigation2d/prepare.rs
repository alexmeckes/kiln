use super::*;

/// Cacheable derived data with private fields. It cannot be deserialized from a
/// checkpoint: reconstruct it from validated authored sources and exact policy.
#[derive(Debug)]
pub struct PreparedNavigation2d {
    pub(super) map: GridMap,
    pub(super) eligible: GridMap,
    pub(super) frame: NavigationGrid2d,
    pub(super) profile: NavigationProfile2d,
    pub(super) exclusions: BTreeSet<GridCell>,
    pub(super) source_hash: String,
    pub(super) preparation_hash: String,
    centers: [Vec<f32>; 2],
    bounds: [[f64; 2]; 2],
    half_extent: f64,
    blocked_prefix: Vec<u32>,
}

pub fn prepare_navigation_grid2d(
    map: &GridMap,
    frame: &NavigationGrid2d,
    profile: &NavigationProfile2d,
    excluded_cells: &BTreeSet<GridCell>,
) -> Result<PreparedNavigation2d, String> {
    validate_navigation_source2d(map, frame)?;
    validate_navigation_profile2d(profile)?;
    if excluded_cells.len() > MAX_NAVIGATION_CELLS2D
        || excluded_cells.iter().any(|cell| !map.contains(*cell))
    {
        return Err("Navigation2D excluded_cells must name existing bounded grid cells".into());
    }
    let source_hash = navigation_grid2d_source_hash(map, frame)?;
    let preparation_hash = engine_core::canonical_hash(&(&source_hash, profile, excluded_cells))?;
    let width = usize::from(map.width);
    let stride = width + 1;
    let has_exclusions = !excluded_cells.is_empty();
    let mut blocked_prefix = vec![0; stride * (usize::from(map.height) + 1)];
    for y in 0..usize::from(map.height) {
        let mut row = 0;
        let row_offset = y * width;
        for x in 0..width {
            let blocked = map.costs[row_offset + x] == 0
                || (has_exclusions && excluded_cells.contains(&[x as u16, y as u16]));
            row += u32::from(blocked);
            blocked_prefix[(y + 1) * stride + x + 1] = blocked_prefix[y * stride + x + 1] + row;
        }
    }
    let origin = frame.origin.map(f64::from);
    let maximum = [
        origin[0] + f64::from(map.width) * f64::from(frame.cell_size[0]),
        origin[1] + f64::from(map.height) * f64::from(frame.cell_size[1]),
    ];
    let centers = [
        (0..map.width)
            .map(|index| validation::axis_center(frame, 0, index))
            .collect(),
        (0..map.height)
            .map(|index| validation::axis_center(frame, 1, index))
            .collect(),
    ];
    let mut prepared = PreparedNavigation2d {
        map: map.clone(),
        eligible: map.clone(),
        frame: *frame,
        profile: *profile,
        exclusions: excluded_cells.clone(),
        source_hash,
        preparation_hash,
        centers,
        bounds: [origin, maximum],
        half_extent: f64::from(profile.radius) + f64::from(profile.skin_width),
        blocked_prefix,
    };
    for index in 0..map.costs.len() {
        if prepared.eligible.costs[index] == 0 {
            continue;
        }
        let cell = [(index % width) as u16, (index / width) as u16];
        let point = prepared.center(cell);
        if !prepared.swept_rectangle_clear(point, point) {
            prepared.eligible.costs[index] = 0;
        }
    }
    Ok(prepared)
}

impl PreparedNavigation2d {
    pub fn source_hash(&self) -> &str {
        &self.source_hash
    }

    pub fn preparation_hash(&self) -> &str {
        &self.preparation_hash
    }

    pub(crate) fn eligible_grid(&self) -> &GridMap {
        &self.eligible
    }

    pub(crate) fn containing_cell_world(&self, point: [f32; 2]) -> Option<GridCell> {
        self.containing_cell(point)
    }

    pub(super) fn center(&self, cell: GridCell) -> [f32; 2] {
        [
            self.centers[0][usize::from(cell[0])],
            self.centers[1][usize::from(cell[1])],
        ]
    }

    pub(super) fn containing_cell(&self, point: [f32; 2]) -> Option<GridCell> {
        let point = point.map(f64::from);
        if (0..2)
            .any(|axis| point[axis] < self.bounds[0][axis] || point[axis] >= self.bounds[1][axis])
        {
            return None;
        }
        let mut cell = [0; 2];
        for axis in 0..2 {
            let coordinate =
                (point[axis] - self.bounds[0][axis]) / f64::from(self.frame.cell_size[axis]);
            cell[axis] = coordinate.floor() as u16;
        }
        self.map.contains(cell).then_some(cell)
    }

    /// Conservative square sweep in the authored world frame. Every cell touched
    /// by the segment's expanded AABB must be walkable; touching blocked geometry
    /// or the outer frame boundary rejects clearance. Invalid numbers are errors,
    /// while bounded points outside this grid simply return false.
    pub fn segment_clear(&self, start: [f32; 2], end: [f32; 2]) -> Result<bool, String> {
        validation::validate_point(start)?;
        validation::validate_point(end)?;
        Ok(self.swept_rectangle_clear(start, end))
    }

    fn swept_rectangle_clear(&self, start: [f32; 2], end: [f32; 2]) -> bool {
        let start = start.map(f64::from);
        let end = end.map(f64::from);
        let mut first = [0; 2];
        let mut last = [0; 2];
        for axis in 0..2 {
            let minimum = start[axis].min(end[axis]) - self.half_extent;
            let maximum = start[axis].max(end[axis]) + self.half_extent;
            let origin = self.bounds[0][axis];
            if minimum <= origin || maximum >= self.bounds[1][axis] {
                return false;
            }
            let size = f64::from(self.frame.cell_size[axis]);
            let count = usize::from([self.map.width, self.map.height][axis]);
            let edge = |index: usize| origin + index as f64 * size;
            // Correct the division's rounded index against exact source edges.
            // Closed intersection includes a cell even at a zero-area contact;
            // no epsilon changes the authored geometry. Division can differ by
            // at most one index under these bounded dimensions and f64 inputs.
            let mut low = (((minimum - origin) / size).floor() as usize).min(count - 1);
            if low > 0 && edge(low) >= minimum {
                low -= 1;
            } else if low + 1 < count && edge(low + 1) < minimum {
                low += 1;
            }
            let mut high = (((maximum - origin) / size).floor() as usize).min(count - 1);
            if edge(high) > maximum {
                high -= 1;
            } else if high + 1 < count && edge(high + 1) <= maximum {
                high += 1;
            }
            first[axis] = low;
            last[axis] = high;
        }
        let stride = usize::from(self.map.width) + 1;
        let [left, bottom] = first;
        let [right, top] = last.map(|index| index + 1);
        let count = self.blocked_prefix[top * stride + right]
            + self.blocked_prefix[bottom * stride + left]
            - self.blocked_prefix[top * stride + left]
            - self.blocked_prefix[bottom * stride + right];
        count == 0
    }

    pub fn inspect(&self) -> NavigationInspection2d {
        let width = usize::from(self.map.width);
        let eligible_cells: Vec<_> = self
            .eligible
            .costs
            .iter()
            .enumerate()
            .filter(|(_, cost)| **cost != 0)
            .map(|(index, _)| [(index % width) as u16, (index / width) as u16])
            .collect();
        NavigationInspection2d {
            source_hash: self.source_hash.clone(),
            preparation_hash: self.preparation_hash.clone(),
            bounds: self.bounds,
            width: self.map.width,
            height: self.map.height,
            cell_size: self.frame.cell_size,
            profile: self.profile,
            effective_half_extent: self.half_extent,
            total_cells: self.map.costs.len(),
            blocked_source_cells: self.map.costs.iter().filter(|cost| **cost == 0).count(),
            excluded_cells: self.exclusions.len(),
            ineligible_cells: self.map.costs.len() - eligible_cells.len(),
            eligible_cells,
        }
    }
}
