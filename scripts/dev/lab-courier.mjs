// The Lab sprite and terrain probes drive the same course using only input.
// Read the resource first so older builds can share a single full snapshot.
import { componentReader, resourceReader } from './verification-snapshots.mjs';

const hero = '89000000-0000-4000-8000-000000000002';
const targets = [-9, -3.5, 8, 12.5];

export function courierReaders(simulation, { animation = false } = {}) {
  const readers = {
    course: resourceReader(simulation, 'lab.course_state@1'),
    transform: componentReader(simulation, hero, 'engine.transform3d@1'),
    motor: componentReader(simulation, hero, 'engine.character_motor2d@1'),
  };
  if (animation)
    readers.animation = componentReader(simulation, hero, 'engine.sprite_animation_state@1');
  return readers;
}

// Use either the live frame or the uninterrupted replay snapshot. The restored
// candidate always receives the exact same input as the reference simulation.
export function courierInput(courier, read) {
  const course = read(courier.course);
  const [x] = read(courier.transform).translation;
  const target = targets[Math.min(course.collected.length, targets.length - 1)];
  const move = x < target - 0.12 ? 1 : x > target + 0.12 ? -1 : 0;
  const jump = read(courier.motor).grounded && ((x > -6.2 && x < -4.8) || (x > 1.1 && x < 3.1));
  return { actions: { 'lab.move': move, 'lab.jump': Number(jump) } };
}
