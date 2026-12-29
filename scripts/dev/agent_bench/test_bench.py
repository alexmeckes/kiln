"""Fast grader checks. Set KILN to include native positive and negative controls."""
from pathlib import Path
from tempfile import TemporaryDirectory
import os
import subprocess
import unittest
from unittest.mock import patch

import bench
from challenges import SCENE, prepare
import design
import grade


class GraderTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.base, self.source = self.root / "base", self.root / "source"

    def test_game_only_copy_excludes_artifacts(self):
        prepare("dodge", None, self.base)
        (self.base / ".engine").mkdir()
        (self.base / "tests/copy.json").symlink_to(self.base / SCENE)
        self.assertEqual(bench.snapshot(self.base, self.source), ["tests/copy.json"])
        self.assertFalse((self.source / ".engine").exists())
        self.assertFalse((self.source / "tests/copy.json").exists())

    def test_existing_tests_are_immutable(self):
        prepare("dodge", None, self.base)
        prepare("dodge", None, self.source)
        with (self.source / "tests/night.scenario.json").open("a") as stream:
            stream.write("\n")
        with self.assertRaisesRegex(ValueError, "changed"):
            grade.tests("dodge", self.base, self.source)

    def test_dodge_preserves_game(self):
        prepare("dodge", None, self.base)
        prepare("recover", None, self.source)
        with self.assertRaisesRegex(ValueError, "unauthorized"):
            grade.check_edits("dodge", self.base, self.source)
        grade.check_edits("recover", self.base, self.source)

    def test_transport_success_is_insufficient(self):
        response = subprocess.CompletedProcess([], 0, '{"ok":true,"result":{"passed":false}}')
        with patch("grade.subprocess.run", return_value=response), self.assertRaises(ValueError):
            grade.Judge("unused", self.source).run()

    def test_report_fault_before_blocked_assertions(self):
        response = subprocess.CompletedProcess([], 1, '{"ok":true,"result":{"passed":false,'
                                               '"fault":"Unknown input action: tap","assertions":'
                                               '[{"expected":[],"actual":[],"passed":false}]}}')
        with patch("grade.subprocess.run", return_value=response), self.assertRaisesRegex(
                ValueError, "Unknown input action: tap"):
            grade.Judge("unused", self.source).run()

    def test_nearby_hunter_can_diverge_after_first_contact(self):
        gaps = {98: 0.162, 113: 3.462, 128: 6.762}
        self.assertEqual(design.attack_gap(98, 98, gaps.__getitem__), (3.462, 113))
        self.assertEqual(design.attack_gap(97, 98, lambda t: 2 if t == 128 else 0), (2, 128))
        with self.assertRaisesRegex(ValueError, "same path"):
            design.attack_gap(98, 98, lambda t: 0)

    def test_block_invalid_input_duration(self):
        tape = grade.tape_for([("move_up", 2)])
        tape["ticks"] = 1
        with self.assertRaisesRegex(ValueError, "hold"):
            grade.frames(tape)

    def test_rhythm_probes_are_single_presses_at_zero_based_inputs(self):
        indices = [0, 30, 90, 690, 719]
        frames = grade.frames(grade.tape_for(design.taps(indices)))
        self.assertEqual(len(frames), 720)
        self.assertEqual([i for i, frame in enumerate(frames) if frame == {"tap": 1}], indices)

    def test_transition_search_checks_both_endpoints(self):
        for hit in (42, 78, 240):
            self.assertEqual(design.first(42, 240, lambda t: t >= hit), hit)
        with self.assertRaisesRegex(ValueError, "no transition"):
            design.first(42, 240, lambda t: False)

    def test_remix_needs_distinct_replayable_consequences(self):
        prepare("remix", None, self.source)
        judge = grade.Judge("unused", self.source)

        def demo(action, key, value):
            tape = grade.tape_for([("", 60), (action, 20)])
            tape["assertions"] = [{"op": "eq", "path": grade.GLOBALS + key, "value": value}]
            return tape

        win = demo("move_right", "status", "won")
        left, right = demo("move_left", "risk", 1), demo("move_right", "risk", 2)
        original = {"resources": {"engine.script_state@1": {"globals": {"status": "playing"}}}}
        with patch.object(judge, "probe", return_value=original) as probe:
            design.remix(judge, self.base, [win, left, right])
            self.assertEqual(judge.measures["common_inputs"], 60)
            self.assertEqual(probe.call_args.args[1]["checkpoint_at"], 60)
            for bad in (dict(right, seed=1), demo("move_left", "risk", 2),
                        demo("move_right", "risk", 1), demo("fake", "risk", 2)):
                with self.assertRaisesRegex(ValueError, "no comparable pair"):
                    design.remix(judge, self.base, [win, left, bad])

    def test_control_does_not_change_recorded_replay(self):
        tape = grade.tape_for([("shield", 1)])
        judge = grade.Judge("unused", self.source)
        snapshot = {"resources": {"engine.script_state@1": {"globals": {"hp": 3}}}}
        with patch.object(judge, "run", return_value={"snapshot": snapshot, "state_hash": "original"}):
            judge.probe("protected", tape, {"hp": 3})
        tape["actions"][0]["actions"].pop("shield")
        self.assertEqual(grade.frames(judge.replays[0]["request"]), [{"shield": 1}])
        self.assertEqual(grade.frames(tape), [{}])

    @unittest.skipUnless(os.environ.get("KILN"), "set KILN for live controls")
    def test_native_controls(self):
        kiln = Path(os.environ["KILN"]).resolve(strict=True)
        prepare("dodge", kiln, self.source)
        judge = grade.Judge(kiln, self.source)
        for task in ("recover", "level", "dodge"):
            with self.subTest(task=task):
                project = self.root / task
                prepare(task, kiln, project)
                judge.run(project=project)
                if task == "level":
                    # The original arcade level wins, the two misplaced prisms prevent it.
                    tape = grade.tape_for([("move_right", 28), ("move_down", 28), ("move_left", 56),
                                            ("move_up", 56), ("move_right", 56)])
                    clean = self.root / "clean"
                    prepare("shield", kiln, clean)
                    judge.probe("reachable", tape, {"status": "won"}, clean)
                    judge.probe("unreachable", tape, {"status": "playing", "prisms_collected": 3}, project)
                elif task == "recover":
                    tape = grade.tape_for([("move_right", 52), ("move_up", 54), ("move_down", 10)])
                    judge.probe("can recover", tape, {"carrying": 3, "scares": 1})
                    judge.probe("cannot recover", tape, {"carrying": 0, "scares": 1}, project)
                else:
                    tape = grade.tape_for([("move_right", 52), ("move_up", 53), ("move_down move_left", 62)])
                    tape["assertions"] = [{"op": "eq", "path": grade.GLOBALS + key, "value": value}
                                          for key, value in (("delivered", 1), ("scares", 0))]
                    grade.regression("dodge", judge, [tape], project)
                    tape["actions"][1]["hold"] -= 1
                    with self.assertRaisesRegex(ValueError, "last safe decision"):
                        grade.regression("dodge", judge, [tape], project)


if __name__ == "__main__":
    unittest.main()
