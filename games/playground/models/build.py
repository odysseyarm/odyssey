"""Builds the models of the sewer and the dungeon. See `docs/design/game-assets.md`.

Run it in Blender 5.1 from `games/playground`:

    blender --background --python-exit-code 1 --python models/build.py -- [name...]
"""

import sys
from collections.abc import Callable
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import boss  # noqa: E402
import creatures  # noqa: E402
import rooms  # noqa: E402
import shapes  # noqa: E402

OUTPUT = Path(__file__).parent.parent / "assets"
CREATURES = creatures.ALL | {"jailer": boss.jailer}


def kit(name: str, pieces: dict[str, Callable[[], None]]) -> None:
    for index, (piece, build) in enumerate(pieces.items()):
        scene = shapes.scene(piece) if index else shapes.start(piece)
        build()
        # Blender numbers names that repeat in a file, so each one gets its piece in front.
        for thing in scene.objects:
            thing.name = f"{piece}.{thing.name}"
    shapes.export(OUTPUT / f"{name}.glb")


def creature(name: str) -> None:
    shapes.start(name)
    CREATURES[name]()
    shapes.export(OUTPUT / f"{name}.glb")


def main() -> None:
    wanted = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    kits = {"sewer": rooms.SEWER, "dungeon": rooms.DUNGEON}
    for name in wanted or [*kits, *CREATURES]:
        if name in kits:
            kit(name, kits[name])
        else:
            creature(name)


main()
