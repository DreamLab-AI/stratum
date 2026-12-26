# Environments

Build every model with `cad run`, much like `uv run`: the same options (`--with`, `-m`,
`--python`, ...) and the same script header. The launcher here is offline: only packages in its
local wheelhouse resolve, and index options have no effect. It needs nothing set up. cad itself is
pinned to this computer's release, and its integrations are worked out from the script's imports
(`import build123d` is the build123d integration), so a script names only its own packages, at
the top of the script:

```python
# /// script
# dependencies = ["numpy>=2"]
# ///
```

`cad run` makes that environment once and keeps it for the runs after. A header may name
`cad[...]` to choose cad's integrations itself (`"cad[build123d]"`), never a version of cad: a
script that pins cad to another release is refused. For a one-off, `cad run --with numpy
src/plate.py` (repeat `--with`, or separate requirements with commas; a local folder or wheel works
too, its path relative to the working directory, or in the block to the script's folder, and the
next run installs it again after an edit). A script with no header inside a Python project (a
`pyproject.toml`) runs with the project's dependencies, its `uv.lock` exactly where it has one
(`--locked` and `--frozen` as uv reads them), subject to the offline wheel archive, as
`uv run` does. A script that stops on an
import says which integration brings it in one line: add what it names to the header. What cannot
be installed beside cad is refused in one line with uv's reason: change the requirement it names,
or see the workspace section of the CAD skill: the engine is offline here, with no way to switch that, and a package outside the image's wheelhouse is not available. A script that
imports `bpy` (Blender) gets cad's blender integration, whose environment is made on Python 3.13, the one
bpy 5.2.3 is built for, with cad and any other integration the script uses beside it.
