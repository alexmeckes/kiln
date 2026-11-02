//! Allocation-free six-plane clipping; preserves the original arithmetic/order.
use glam::Vec3;
// A half-plane emits at most two vertices per input vertex. This conservative
// bound (3 * 2^6), unlike the geometric nine-vertex bound, does not rely on
// floating-point intersections remaining perfectly convex or nonduplicated.
const MAX_VERTICES: usize = 3 << 6;
pub(crate) struct Scratch {
    buffers: [[Vec3; MAX_VERTICES]; 2],
}
impl Default for Scratch {
    fn default() -> Self {
        Self {
            buffers: [[Vec3::ZERO; MAX_VERTICES]; 2],
        }
    }
}
impl Scratch {
    pub fn clip(&mut self, triangle: [Vec3; 3], half: Vec3) -> &[Vec3] {
        self.buffers[0][..3].copy_from_slice(&triangle);
        let mut active = 0;
        let mut len = 3;
        for axis in 0..3 {
            for sign in [-1., 1.] {
                if len == 0 {
                    return &[];
                }
                let (first, second) = self.buffers.split_at_mut(1);
                let (input, output) = if active == 0 {
                    (&first[0], &mut second[0])
                } else {
                    (&second[0], &mut first[0])
                };
                let mut previous = input[len - 1];
                let mut a = half[axis] - sign * previous[axis];
                let mut written = 0;
                for &current in &input[..len] {
                    let b = half[axis] - sign * current[axis];
                    if (a >= 0.) != (b >= 0.) {
                        output[written] = previous + (current - previous) * (a / (a - b));
                        written += 1;
                    }
                    if b >= 0. {
                        output[written] = current;
                        written += 1;
                    }
                    previous = current;
                    a = b;
                }
                active = 1 - active;
                len = written;
            }
        }
        &self.buffers[active][..len]
    }
}
