// Public controls and complete-state observations for the animated capsule course.
// Movement, animation and collision math run only inside the published Rust game.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';

export async function checkCollisionCourse({ page, run, initial, retain, output }) {
  const entities = initial.state.scene.entities;
  const body = Object.keys(entities).find(
    (id) => entities[id].components['engine.character_root_motion@1'],
  );
  assert.ok(body, 'Collision course must bind animation to a capsule');
  const rig = entities[body].components['engine.character_root_motion@1'].rig;
  const localRig = entities[rig].components['engine.transform3d@1'];
  const components = (capture) => capture.state.scene.entities[body].components;
  const pose = (capture) => components(capture)['engine.transform3d@1'];
  const motor = (capture) => components(capture)['engine.character_motor@1'];
  const receipt = (capture) => components(capture)['engine.character_motion@1'].receipt;
  const advance = (ticks) => page.evaluate((n) => window.lab.advance(n), ticks);
  const observe = (capture) => {
    const sample = components(capture)['engine.character_root_motion_state@1'].sample;
    const movement = receipt(capture);
    const source = capture.state.scene.entities[rig].components;
    assert.equal(movement.tick, capture.state.tick - 1);
    assert.equal(sample.tick, movement.tick);
    assert.equal(source['engine.root_motion_state@1'].sampled_tick, sample.tick);
    assert.deepEqual(sample.requested_displacement, movement.requested_displacement);
    assert.equal(sample.delta_yaw, movement.delta_yaw);
    assert.deepEqual(pose(capture).translation, movement.end_translation);
    assert.deepEqual(pose(capture).rotation, movement.end_rotation);
    assert.deepEqual(source['engine.transform3d@1'], localRig);
    assert.equal(source['lab.motion_consumption@1'], undefined, 'No second visual consumer');
    assert.equal(components(capture)['engine.character_motion@1'].request, undefined);
    assert.deepEqual(motor(capture).desired_velocity, [0, 0]);
  };
  const readout = async (capture) => {
    const value = capture.state.resources['lab.collision_readout@1'];
    const boxes = [];
    for (const [id, entity] of Object.entries(capture.state.scene.entities)) {
      const binding = entity.components['engine.ui@1']?.binding;
      if (binding?.resource !== 'lab.collision_readout@1') continue;
      const node = page.locator(`#ui [data-entity-id="${id}"]`);
      assert.equal(await node.isVisible(), true);
      assert.equal(await node.textContent(), value[binding.pointer.slice(1)]);
      const box = await node.boundingBox();
      assert.ok(
        box && box.x >= 0 && box.y >= 0 && box.x + box.width <= 1280 && box.y + box.height <= 800,
      );
      boxes.push(box);
    }
    assert.equal(boxes.length, 2);
    assert.ok(
      boxes[0].y + boxes[0].height <= boxes[1].y || boxes[1].y + boxes[1].height <= boxes[0].y,
    );
  };
  const saveAt = async (phase, actions) => {
    const saved = await page.evaluate((input) => window.lab.savedRoundtrip(input), actions);
    const bytes = JSON.stringify(saved, null, 2) + '\n';
    const path = resolve(output, `collision-${run.backend}-${phase}-save.json`);
    await writeFile(path, bytes);
    run.course_saves ??= [];
    run.course_saves.push({
      phase,
      path,
      sha256: createHash('sha256').update(bytes).digest('hex'),
    });
  };

  const settled = await advance(30);
  assert.equal(motor(settled).grounded, true);
  observe(settled);
  await page.keyboard.down('KeyW');
  const blocked = await advance(120);
  assert.ok(blocked.mapped.every((input) => input.actions['lab.forward'] === 1));
  assert.ok(pose(blocked).translation[2] > -3.3 && pose(blocked).translation[2] < -3.15);
  assert.ok(receipt(blocked).requested_displacement[2] < -0.04);
  assert.ok(Math.abs(receipt(blocked).applied_displacement[2]) < 0.001);
  assert.equal(receipt(blocked).blocked, true);
  observe(blocked);
  await readout(blocked);
  await retain(page, run, 'wall-blocked', blocked);
  await saveAt('wall', { 'lab.forward': 1, 'lab.strafe': 0.4 });
  run.checks.push(
    'physical_forward_hits_wall_without_tunneling',
    'wall_request_and_shortfall_visible',
    'blocked_save_continues_exactly',
  );

  await page.keyboard.down('KeyD');
  const sliding = await advance(120);
  assert.ok(
    sliding.mapped.every(
      (input) => input.actions['lab.forward'] === 1 && input.actions['lab.strafe'] === 1,
    ),
  );
  assert.ok(pose(sliding).translation[0] > 2.9 && pose(sliding).translation[2] > -3.3);
  assert.ok(receipt(sliding).applied_displacement[0] > 0.02);
  assert.equal(receipt(sliding).blocked, true);
  observe(sliding);
  await retain(page, run, 'wall-slide', sliding);
  run.checks.push('physical_diagonal_slides_along_wall');

  await page.keyboard.up('KeyW');
  await advance(60);
  await page.keyboard.up('KeyD');
  await page.keyboard.down('KeyW');
  const stairs = await advance(120);
  assert.ok(pose(stairs).translation[0] > 5.9 && pose(stairs).translation[2] < -8);
  assert.ok(pose(stairs).translation[1] > 2.75);
  assert.equal(motor(stairs).grounded, true);
  observe(stairs);
  await retain(page, run, 'stairs', stairs);
  run.checks.push('authored_stride_climbs_stair_lane');

  let falling;
  for (let tick = 0; tick < 120; tick++) {
    // Search at reduced size, then redraw the tick that is captured at full size.
    falling = await page.evaluate(() => window.lab.advance(1, null, null, 0.25));
    if (!motor(falling).grounded && motor(falling).vertical_velocity < -0.1) break;
  }
  await page.evaluate(() => window.lab.redraw());
  assert.equal(motor(falling).grounded, false);
  assert.ok(motor(falling).vertical_velocity < -0.1);
  observe(falling);
  await retain(page, run, 'falling', falling);
  await saveAt('airborne', { 'lab.forward': 1 });
  run.checks.push('walking_off_landing_uses_controller_gravity', 'airborne_save_continues_exactly');
  const landed = await advance(60);
  await page.keyboard.up('KeyW');
  assert.equal(motor(landed).grounded, true);
  assert.ok(pose(landed).translation[1] < 1.9);

  await page.keyboard.down('Space');
  const jumpStart = await advance(1);
  await page.keyboard.up('Space');
  const jumped = await advance(8);
  assert.equal(jumpStart.mapped[0].actions['lab.jump'], 1);
  assert.equal(motor(jumped).grounded, false);
  assert.ok(pose(jumped).translation[1] > pose(landed).translation[1] + 0.5);
  observe(jumped);
  await retain(page, run, 'jump', jumped);
  await advance(60);
  run.checks.push('physical_jump_coexists_with_displacement_mode');

  await page.keyboard.down('KeyW');
  await page.keyboard.down('KeyQ');
  const turned = await advance(120);
  await page.keyboard.up('KeyW');
  await page.keyboard.up('KeyQ');
  assert.ok(
    turned.mapped.every(
      (input) => input.actions['lab.forward'] === 1 && input.actions['lab.turn'] === 1,
    ),
  );
  assert.ok(pose(turned).rotation[1] > 0.7 && pose(turned).rotation[1] < 0.71);
  assert.ok(pose(turned).translation[0] < pose(landed).translation[0] - 3);
  observe(turned);
  await readout(turned);
  await retain(page, run, 'turn', turned);
  const stopped = await advance(30);
  assert.deepEqual(receipt(stopped).requested_displacement, [0, 0, 0]);
  assert.equal(receipt(stopped).delta_yaw, 0);
  assert.ok(Math.abs(pose(stopped).translation[0] - pose(turned).translation[0]) < 0.0001);
  assert.ok(Math.abs(pose(stopped).translation[2] - pose(turned).translation[2]) < 0.0001);
  observe(stopped);
  run.checks.push(
    'physical_turn_moves_capsule_in_previous_heading',
    'neutral_input_has_no_blocked_motion_backlog',
    'visual_rig_local_compensation_remains_unchanged',
    'fresh_source_request_and_receipt_agree',
    'current_collision_readout_is_visible',
  );
}
