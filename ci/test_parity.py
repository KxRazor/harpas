"""Regression tests for the required parity check. Run with python3 -B ci/test_parity.py."""

import unittest

from parity import scope, shards, weights


class ScopeTests(unittest.TestCase):
    def test_documentation_only(self):
        self.assertEqual(scope(["README.md", "docs/world.md", "changelog.d/crop.added.md"]), "skip")

    def test_crate_and_transitive_dependents_once(self):
        self.assertEqual(scope([
            "docs/parity.md",
            "crates/harpas-engine/src/world.rs",
            "crates/harpas-engine/tests/mining_parity.rs",
            "crates/harpas-protocol-java/schema/26.1/play.toml",
        ]), "rdeps(=harpas-engine) | rdeps(=harpas-protocol-java)")

    def test_rename_out_of_a_crate_still_tests_it(self):
        # git diff --no-renames reports the deletion and addition separately.
        self.assertEqual(scope(["crates/harpas-server/tests/file.rs", "docs/file.rs"]),
                         "rdeps(=harpas-server)")

    def test_shared_or_unrecognized_change_wins(self):
        for path in ["Cargo.lock", "crates/harpas-engine/Cargo.toml", "ci/parity.py",
                     "crates/harpas-core/src/lib.rs", "crates/harpas-new/src/lib.rs",
                     "rust-toolchain.toml", ".config/nextest.toml", "unknown\nREADME.md.txt"]:
            with self.subTest(path=path):
                self.assertEqual(scope(["crates/harpas-java/src/lib.rs", path]), "all()")


def inventory(**binaries):
    suites = {}
    for binary, tests in binaries.items():
        cases = {name: {"filter-match": {"status": "matches"}} for name in tests}
        suites[binary] = {"testcases": cases}
    return {"rust-suites": suites}


class ShardTests(unittest.TestCase):
    def test_only_matching_cases_exactly_once(self):
        data = inventory(a=["same", "skip"], b=["same", "new"])
        data["rust-suites"]["a"]["testcases"]["skip"]["filter-match"]["status"] = "mismatch"
        groups = shards(data, {}, pull_request=True)
        self.assertEqual(len(groups), 1)
        self.assertCountEqual(groups[0], [
            "(binary_id(=a) & test(=same))",
            "(binary_id(=b) & test(=same))",
            "(binary_id(=b) & test(=new))",
        ])

    def test_empty_selection_is_an_error(self):
        with self.assertRaises(ValueError):
            shards(inventory(), weights(), pull_request=True)

    def test_cost_balancing_and_case_override(self):
        data = inventory(a=["long", "short", "other"])
        groups = shards(data, {"a": 300, "a/long": 600}, pull_request=True)
        self.assertEqual(groups[0], ["(binary_id(=a) & test(=long))"])
        self.assertEqual(len(groups[1]), 2)

    def test_exclusive_case_occupies_the_whole_runner(self):
        data = inventory(**{"harpas-server::world_loading": ["start"], "other": ["fast"]})
        groups = shards(data, {"harpas-server::world_loading": 240}, pull_request=True)
        self.assertEqual(len(groups), 2)

    def test_runner_limits(self):
        data = inventory(a=[f"case_{i}" for i in range(12)])
        for pr, expected in [(True, 8), (False, 4)]:
            groups = shards(data, {"a": 800}, pull_request=pr)
            self.assertEqual(len(groups), expected)
            self.assertTrue(all(groups))
            self.assertEqual(sum(map(len, groups)), 12)


if __name__ == "__main__":
    unittest.main()
