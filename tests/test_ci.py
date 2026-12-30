"""Fast checks for the gates themselves, independent of the runner's clock."""

from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

from bench import run
from tools import ci


class Commits(unittest.TestCase):
    def test_headers_and_bodies(self):
        for message in [
            "fix(std/fs): close the file\n\nExplain why.\n",
            "feat!: remove an obsolete flag",
            "ci: " + "a" * 96,
        ]:
            self.assertIsNone(ci.message_error(message), message)
        for message in [
            "",
            "oops: change something",
            "fix(): empty scope",
            "fix(API): bad scope",
            "fix: Missing lowercase start",
            "fix: trailing period.",
            "fix:  extra space",
            "fix: missing blank line\nbody",
            "fixup! fix: close the file",
            "Merge pull request #1",
            "ci: " + "a" * 97,
        ]:
            self.assertIsNotNone(ci.message_error(message), message)

    def test_title_and_earlier_commit_both_checked(self):
        pr = {"head": {"sha": "tip"}, "title": "WIP"}
        with patch.object(ci, "revision", return_value="tip"), patch.object(ci, "git") as git:
            git.return_value = "tip\nfeat: valid\n\0earlier\nWIP\n\0"
            with self.assertRaises(SystemExit) as error:
                ci.commits("base", pr)
            self.assertIn("PR title", str(error.exception))
            self.assertIn("earlier", str(error.exception))
            self.assertEqual(git.call_args.args[-1], "base..tip")

    def test_revision_selection(self):
        with patch.object(ci, "revision", side_effect=lambda ref: ref):
            self.assertEqual(ci.baseline({"before": "push-base"}), "push-base")
            self.assertEqual(ci.baseline({"merge_group": {"base_sha": "queue-base"}}), "queue-base")
            self.assertEqual(
                ci.baseline({"pull_request": {"base": {"sha": "pr-base"}}, "before": "old-tip"}), "pr-base"
            )
            event = {"before": "0" * 40, "repository": {"default_branch": "main"}}
            with patch.object(ci, "git", return_value="fork\n"):
                self.assertEqual(ci.baseline(event), "fork")
            with patch.object(ci, "git", return_value="HEAD\n"):
                self.assertEqual(ci.baseline(event), "HEAD^")
            with self.assertRaises(SystemExit):
                ci.baseline({"before": "HEAD"})


class Performance(unittest.TestCase):
    def test_alternation_outlier_and_threshold(self):
        order = []

        def sample(side):
            order.append(side)
            if len(order) == 2:
                return 1000
            return (100, 105)[side]

        measurement = run.paired(sample, run.RUN_LIMIT)
        self.assertEqual(order[:4], [0, 1, 1, 0])
        self.assertEqual(measurement.count, 7)
        self.assertEqual(measurement.ratio, 1.05)
        run.check_limits({"fib/native": (measurement, measurement)})

    def test_noisy_cases_collect_more_samples_without_lifting_the_limit(self):
        for median in (100, 106):
            candidates = iter([median - 15, median, median + 15] * 14)
            result = run.paired(lambda side: next(candidates) if side else 100, run.RUN_LIMIT)
            self.assertEqual(result.count, 42)
            self.assertAlmostEqual(result.spread, 0.15)
            if median == 100:
                run.check_limits({"bst/native": (result, result)})
            else:
                with self.assertRaisesRegex(RuntimeError, "bst/native run"):
                    run.check_limits({"bst/native": (result, result)})

    def test_individual_regression_blocks_even_with_faster_other_programs(self):
        fast = run.paired(lambda side: (100, 50)[side], run.RUN_LIMIT)
        slow = run.paired(lambda side: (100, 106)[side], run.RUN_LIMIT)
        build = run.paired(lambda side: (100, 111)[side], run.BUILD_LIMIT)
        self.assertEqual(slow.count, 14)
        self.assertEqual(build.count, 14)
        with self.assertRaises(RuntimeError) as error:
            run.check_limits({"fib/native": (fast, slow), "sort/llvm": (build, fast)})
        self.assertIn("fib/native run", str(error.exception))
        self.assertIn("sort/llvm build", str(error.exception))

    def test_measurement_and_output_failures_are_fatal(self):
        with self.assertRaisesRegex(RuntimeError, "no measurements"):
            run.check_limits({})
        with self.assertRaisesRegex(RuntimeError, "exited with 3"):
            run.timed([sys.executable, "-c", "raise SystemExit(3)"])
        with self.assertRaisesRegex(RuntimeError, "OUTPUT DIFFERS"):
            run.run(Path(shutil.which("true")), b"expected output")

    def test_removed_or_rewritten_benchmarks(self):
        with tempfile.TemporaryDirectory() as tmp:
            old = Path(tmp) / "base"
            new = Path(tmp) / "head"
            old.mkdir()
            new.mkdir()
            with self.assertRaisesRegex(RuntimeError, "missing benchmark"):
                list(run.workloads(old, new))
            shutil.copy(run.ROOT / "bench/fib.gl", old)
            shutil.copy(run.ROOT / "bench/sort.gl", new)
            with self.assertRaisesRegex(RuntimeError, "removed benchmarks"):
                list(run.workloads(old, new))
            shutil.copy(new / "sort.gl", new / "fib.gl")
            self.assertEqual([p for _, p in run.workloads(old, new)], [old / "fib.gl", new / "fib.gl", new / "sort.gl"])


if __name__ == "__main__":
    unittest.main()
