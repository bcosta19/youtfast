import unittest

import arch_check

DIAGRAM = """
## Crate layers

```mermaid
flowchart TB
    L2["2 · top<br/>views"]
    L1["1 · middle-a & middle-b<br/>logic"]
    L0["0 · base<br/>types"]
    L2 --> L1 --> L0
```

## Next section

    L9["9 · ignored<br/>outside the section"]
"""


def package(name, *dependencies, kind=None, target=None):
    return {"name": name, "dependencies": [
        {"name": dependency, "kind": kind, "target": target} for dependency in dependencies]}


class ArchCheckTests(unittest.TestCase):
    def test_layers_read_every_crate_of_the_section_only(self):
        self.assertEqual(arch_check.layers(DIAGRAM),
                         {"top": 2, "middle-a": 1, "middle-b": 1, "base": 0})

    def test_a_crate_on_two_layers_is_refused(self):
        with self.assertRaisesRegex(ValueError, "base is on layers 1 and 0"):
            arch_check.layers(DIAGRAM.replace("middle-b", "base"))

    def test_only_the_fenced_diagram_controls_the_policy(self):
        text = DIAGRAM.replace("```mermaid", 'L3["3 · ignored"]\n```mermaid')
        self.assertNotIn("ignored", arch_check.layers(text))
        with self.assertRaisesRegex(ValueError, "duplicate node"):
            arch_check.layers(DIAGRAM.replace("flowchart TB", 'flowchart TB\n L1["1 · extra"]'))
        with self.assertRaisesRegex(ValueError, "arrows"):
            arch_check.layers(DIAGRAM.replace("L2 --> L1 --> L0", "L2 --> L0 --> L1"))

    def test_resolved_external_path_back_to_workspace_is_checked_by_id(self):
        metadata = {
            "packages": [{"id": "a", "name": "base"}, {"id": "b", "name": "top"},
                         {"id": "external", "name": "top"}],
            "workspace_members": ["a", "b"],
            "resolve": {"nodes": [{"id": "a", "dependencies": ["external"]},
                                  {"id": "external", "dependencies": []},
                                  {"id": "b", "dependencies": []}]},
        }
        layers = {"base": 0, "top": 1}
        self.assertEqual(list(arch_check.resolved_violations(layers, metadata)), [])
        metadata["resolve"]["nodes"][1]["dependencies"].append("b")
        self.assertIn("base -> top -> top", next(arch_check.resolved_violations(layers, metadata)))

    def test_downward_and_external_dependencies_pass(self):
        packages = [package("top", "middle-a", "base", "serde"),
                    package("middle-a", "base"), package("middle-b"), package("base")]
        self.assertEqual(arch_check.violations(arch_check.layers(DIAGRAM), packages), [])

    def test_same_and_higher_layer_dependencies_fail_whatever_their_kind(self):
        packages = [package("top"), package("middle-a", "middle-b", kind="dev"),
                    package("middle-b"), package("base", "top", kind="build", target="cfg(windows)")]
        self.assertEqual(arch_check.violations(arch_check.layers(DIAGRAM), packages), [
            "base (layer 0) depends on top (layer 2, a higher layer) [build, cfg(windows)]",
            "middle-a (layer 1) depends on middle-b (layer 1, its own layer) [dev]",
        ])

    def test_the_diagram_and_the_workspace_name_the_same_crates(self):
        packages = [package("top"), package("middle-a"), package("base"), package("new")]
        self.assertEqual(arch_check.violations(arch_check.layers(DIAGRAM), packages), [
            "new: workspace crate missing from the layer diagram",
            "middle-b: on the layer diagram but not a workspace crate",
        ])


if __name__ == "__main__":
    unittest.main()
