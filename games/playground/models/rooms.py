"""The pieces the sewer and the dungeon are built from. Each piece is a scene of its own.

Pieces of the sewer start at their near edge and run 4 m away from the player, which is +Y here.
Pieces of the dungeon fill cells of 4 m by 4 m. Walls, doorways and doors stand on the edge of a
cell, face the player, and have their origin in the middle of that edge. All stand on height 0.
"""

from collections.abc import Callable, Sequence
from math import atan2, cos, hypot, pi, sin, sqrt, tau

import bmesh
import bpy
from mathutils import Vector

import shapes
from creatures import cranium
from flesh import Clay, prop
from kinds import Faces, Point
from shapes import Shape

LENGTH = 4.0
# Half the width of the tunnel, the height at which its arch starts, and the rise of the arch.
HALF, SPRING, RISE = 2.4, 1.1, 1.9
CHANNEL = 1.15
WATER = -0.22
BED = -0.6

CELL = 4.0
WALL = 3.2


def empty(name: str, at: Point, turn: Point = (0, 0, 0)) -> bpy.types.Object:
    """A named place that the game can look up, for example where a creature appears."""
    node = bpy.data.objects.new(name, None)
    bpy.context.scene.collection.objects.link(node)
    node.location, node.rotation_euler = at, turn
    return node


def shade(shape: Shape, tint: Point, spread: float = 0.12) -> Point:
    """The tint, a little lighter or darker, so that stones next to each other differ."""
    light = 1 + shape.random.uniform(-spread, spread)
    return tuple(min(c * light, 1) for c in tint)


# Sewer


def profile(steps: int) -> list[tuple[float, float]]:
    """The inside of the tunnel from the left walkway over the arch to the right one."""
    points = [(-HALF, SPRING * s / 7) for s in range(7)]
    points += [
        (-HALF * cos(pi * s / steps), SPRING + RISE * sin(pi * s / steps))
        for s in range(steps + 1)
    ]
    points += [(HALF, SPRING * s / 7) for s in range(6, -1, -1)]
    return points


def lengths(outline: Sequence[tuple[float, float]]) -> list[float]:
    """The distance along the outline to each of its points."""
    along = [0.0]
    for a, b in zip(outline, outline[1:]):
        along.append(along[-1] + hypot(b[0] - a[0], b[1] - a[1]))
    return along


def face_toward(faces: Faces, target: Callable[[Vector], Vector]) -> None:
    """Flips the faces that look away from `target(center)`."""
    for face in faces:
        face.normal_update()
        at = face.calc_center_median()
        if face.normal.dot(target(at) - at) < 0:
            face.normal_flip()


def vault(shape: Shape, inside: Callable[[float, float, float], bool]) -> None:
    """The brick shell, left open where `inside(side, y, z)` is true."""
    outline = profile(30)
    rows = round(LENGTH / 0.2)
    along = lengths(outline)
    verts, uv = [], {}
    for row in range(rows + 1):
        y = LENGTH * row / rows
        line = []
        for step, (x, z) in enumerate(outline):
            # The dents repeat every 4 m, so that pieces meet without a gap.
            dent = 0.018 * sin(tau * y / LENGTH * 2 + step * 0.9) + 0.012 * sin(
                tau * y / LENGTH * 5 - step * 1.7
            )
            out = Vector((x, 0, z - SPRING if z > SPRING else 0)).normalized()
            vert = shape.mesh.verts.new(Vector((x, y, z)) + out * (dent + 0.02))
            uv[vert] = (y / 1.6, along[step] / 1.6)
            line.append(vert)
        verts.append(line)
    faces = []
    for low, high in zip(verts, verts[1:]):
        for step in range(len(outline) - 1):
            corners = (low[step], low[step + 1], high[step + 1], high[step])
            middle = sum((vert.co for vert in corners), Vector()) / 4
            if inside(1 if middle.x > 0 else -1, middle.y, middle.z):
                continue
            faces.append(shape.mesh.faces.new(corners))
    shape.finish(faces, "brick", (1, 1, 1), True, uv)
    middle = Vector((0, LENGTH / 2, SPRING))
    face_toward(faces, lambda _: middle)


def ring(shape: Shape, y: float) -> None:
    """A stone rib. It breaks the beam, and hides the joint between two pieces."""
    count, deep, out = 17, 0.34, 0.13
    for index in range(count):
        a = pi * (index + 0.5) / count
        at = (-(HALF - out / 2) * cos(a), y, SPRING + (RISE - out / 2) * sin(a))
        lean = Vector((sin(a) * HALF, 0, cos(a) * RISE))
        turn = -Vector((1, 0, 0)).rotation_difference(lean.normalized()).to_euler().y
        wide = pi * (HALF + RISE) / 2 / count * (0.94 + 0.08 * abs(cos(a)))
        size = (wide, deep * shape.random.uniform(0.92, 1.05), out + 0.12)
        shape.block(
            "slab",
            size,
            at,
            (0, -turn, 0),
            shade(shape, (0.72, 0.66, 0.58)),
            0.025,
            0.008,
        )
    for side in (-1, 1):
        for index in range(3):
            at = (side * (HALF - out / 2 + 0.03), y, SPRING * (index + 0.5) / 3)
            size = (
                out + 0.12,
                deep * shape.random.uniform(0.92, 1.05),
                SPRING / 3 - 0.015,
            )
            shape.block(
                "slab",
                size,
                at,
                (0, 0, 0),
                shade(shape, (0.72, 0.66, 0.58)),
                0.025,
                0.008,
            )


def floor(shape: Shape) -> None:
    """Two walkways with stone edges, and the channel between them."""
    for side in (-1, 1):
        count = round(LENGTH / 0.8)
        for index in range(count):
            y = (index + 0.5) * LENGTH / count
            size = (0.36, LENGTH / count - 0.02, 0.3)
            at = (
                side * (CHANNEL + 0.17),
                y,
                -0.14 + shape.random.uniform(-0.012, 0.012),
            )
            shape.block(
                "slab",
                size,
                at,
                (0, shape.random.uniform(-0.02, 0.02), 0),
                shade(shape, (0.80, 0.75, 0.66)),
                0.03,
                0.01,
            )
            wide = HALF - CHANNEL - 0.33
            size = (wide + 0.08, LENGTH / count - 0.015, 0.2)
            at = (
                side * (CHANNEL + 0.36 + wide / 2),
                y,
                -0.115 + shape.random.uniform(-0.01, 0.01),
            )
            shape.block(
                "slab",
                size,
                at,
                (0, 0, 0),
                shade(shape, (0.62, 0.57, 0.50)),
                0.02,
                0.006,
            )
        bank = [
            (side * CHANNEL, 0, BED),
            (side * CHANNEL, LENGTH, BED),
            (side * CHANNEL, LENGTH, -0.2),
            (side * CHANNEL, 0, -0.2),
        ]
        sheet(shape, "brick", bank if side < 0 else bank[::-1], (0.6, 0.62, 0.55))
    sheet(
        shape,
        "slab",
        [
            (-CHANNEL, 0, BED),
            (CHANNEL, 0, BED),
            (CHANNEL, LENGTH, BED),
            (-CHANNEL, LENGTH, BED),
        ],
        (0.35, 0.36, 0.28),
    )


def sheet(
    shape: Shape, skin: str, corners: Sequence[Point], tint: Point = (1, 1, 1)
) -> bmesh.types.BMFace:
    face = shape.mesh.faces.new([shape.mesh.verts.new(corner) for corner in corners])
    shape.finish([face], skin, tint, False)
    return face


def water() -> None:
    """A sheet of its own, so that the game can move its texture."""
    shape = Shape(9)
    sheet(
        shape,
        "water",
        [
            (-CHANNEL, 0, WATER),
            (CHANNEL, 0, WATER),
            (CHANNEL, LENGTH, WATER),
            (-CHANNEL, LENGTH, WATER),
        ],
    )
    shape.object("water")


def sewer_straight() -> None:
    shape = Shape(11)
    vault(shape, lambda *_: False)
    ring(shape, 0.0)
    floor(shape)
    shape.object("tunnel")
    water()


PIPES = ((-1, 1.3), (-1, 2.9), (1, 2.1))


def sewer_pipes() -> None:
    """Rats and bugs leave through three open pipes. Each `spawn` empty points out of its pipe."""
    shape = Shape(12)
    high = 0.66

    def open_pipe(side: float, y: float, z: float) -> bool:
        return any(side == s and hypot(y - at, z - high) < 0.44 for s, at in PIPES)

    vault(shape, open_pipe)
    ring(shape, 0.0)
    floor(shape)
    for index, (side, y) in enumerate(PIPES):
        turn = (0, side * pi / 2, 0)
        # An open profile that runs down faces its axis, and one that runs up faces away from it.
        lip = [
            (0.58, -0.08),
            (0.58, 0.16),
            (0.56, 0.2),
            (0.4, 0.2),
            (0.4, 0.3),
            (0.33, 0.3),
            (0.33, -0.05),
        ]
        shape.lathe(
            "iron",
            lip,
            20,
            (side * (HALF - 0.02), y, high),
            (0, -side * pi / 2, 0),
            (0.95, 0.85, 0.75),
            False,
        )
        shape.lathe(
            "iron",
            [(0.34, 1.1), (0.34, -0.3)],
            20,
            (side * HALF, y, high),
            turn,
            (0.5, 0.42, 0.36),
            False,
        )
        shape.lathe(
            "dark", [(0.34, 1.05), (0.34, 1.1)], 20, (side * HALF, y, high), turn
        )
        for bolt in range(8):
            a = tau * bolt / 8
            at = (side * (HALF - 0.23), y + cos(a) * 0.485, high + sin(a) * 0.485)
            shape.ball("iron", 0.03, at, (0.8, 0.75, 0.7), sides=6)
        for drip in range(5):
            wide = 0.035 + 0.02 * (drip % 3)
            at = (
                side * (HALF - 0.05),
                y - 0.16 + drip * 0.08,
                high - 0.55 - 0.05 * (drip % 2),
            )
            shape.ball(
                "skin",
                (0.03, wide, 0.12 + 0.05 * ((drip * 2) % 3)),
                at,
                (0.30, 0.36, 0.18),
                sides=8,
            )
        empty(
            f"spawn_{index}",
            (side * (HALF + 0.6), y, high - 0.33),
            (0, 0, -side * pi / 2),
        )
    shape.object("tunnel")
    water()


def sewer_passage() -> None:
    """A side passage on the right. A player leans left to look into it.

    It slants away from the player. When the piece starts 5 m behind the glass, they see 1.1 m of
    the passage from the middle of the screen, and all 2.4 m after they lean 0.9 m.
    """
    shape = Shape(13)
    middle, half, top, slant = 2.2, 1.1, 0.8, 1.8

    def beside(z: float) -> float:
        """The middle of a stone that is nearly flush with the wall."""
        up = max(z - SPRING, 0) / RISE
        return HALF * sqrt(1 - up * up) + 0.13

    def arch(side: float, y: float, z: float, grow: float = 0.0) -> bool:
        across = abs(y - middle)
        if side < 0 or across > half + grow:
            return False
        return z < top + grow or hypot(across, z - top) < half + grow

    vault(shape, lambda side, y, z: arch(side, y, z, 0.16))
    ring(shape, 0.0)
    floor(shape)
    stones, tall = 13, 0.34
    out = half + tall / 2
    for index in range(stones):
        faces = shape.block(
            "slab",
            (0.42, pi * out / stones - 0.014, tall),
            tint=shade(shape, (0.78, 0.72, 0.63)),
            bevel=0.025,
            wear=0.004,
        )
        # Bending the stones, instead of turning each one, keeps their joints parallel.
        for vert in {vert for face in faces for vert in face.verts}:
            deep, along, up = vert.co
            a = pi * (index + 0.5) / stones + along / out
            z = top + sin(a) * (out + up)
            vert.co = (beside(z) + deep, middle - cos(a) * (out + up), z)
    for index in range(3):
        for side in (-1, 1):
            at = (beside(0), middle + side * out, top * (index + 0.5) / 3)
            shape.block(
                "slab",
                (0.42, tall, top / 3 - 0.012),
                at,
                (0, 0, 0),
                shade(shape, (0.78, 0.72, 0.63)),
                0.025,
                0.008,
            )
    deep = 2.4
    outline = [(-half, 0), (-half, top / 2), (-half, top)]
    outline += [
        (-half * cos(pi * s / 12), top + half * sin(pi * s / 12)) for s in range(1, 12)
    ]
    outline += [(half, top), (half, top / 2), (half, 0)]
    rows = [
        [
            (HALF + deep * r / 6, middle + y + slant * deep * r / 6, z)
            for y, z in outline
        ]
        for r in range(7)
    ]
    made = [[shape.mesh.verts.new(point) for point in row] for row in rows]
    along = lengths(outline)
    long = hypot(deep, slant * deep)
    uv = {
        vert: (long * r / 6 / 1.6, along[s] / 1.6)
        for r, row in enumerate(made)
        for s, vert in enumerate(row)
    }
    faces = [
        shape.mesh.faces.new((low[s], low[s + 1], high[s + 1], high[s]))
        for low, high in zip(made, made[1:])
        for s in range(len(outline) - 1)
    ]
    shape.finish(faces, "brick", (0.85, 0.85, 0.85), True, uv)
    face_toward(
        faces, lambda at: Vector((at.x, middle + slant * (at.x - HALF), top * 0.8))
    )
    near, far = middle - half, middle + half
    ground = [
        (HALF, near, 0),
        (HALF + deep, near + slant * deep, 0),
        (HALF + deep, far + slant * deep, 0),
        (HALF, far, 0),
    ]
    sheet(shape, "slab", ground, (0.62, 0.57, 0.5))
    end = (HALF + deep, middle + slant * deep, (top + half) / 2)
    shape.block("dark", (0.1, half * 2 + 0.2, top + half + 0.2), end, bevel=0)
    empty(
        "spawn_0",
        (HALF + 1.6, middle + slant * 1.6 + 0.65, 0),
        (0, 0, -atan2(1, slant)),
    )
    shape.object("tunnel")
    water()


def outlets(shape: Shape, places: Sequence[float], radius: float, high: float) -> None:
    """The wall that closes the tunnel, with a round outlet at each of `places`.

    A grate closes every outlet. Its hinge is on the side of the nearer wall, or on the left.
    """
    outline = [(-HALF, BED), *profile(24), (HALF, BED)]
    loops = [outline]
    for middle in places:
        loops.append(
            [
                (middle + cos(tau * s / 28) * radius, high + sin(tau * s / 28) * radius)
                for s in range(28)
            ]
        )
    edges = []
    for loop in loops:
        verts = [shape.mesh.verts.new((x, 0, z)) for x, z in loop]
        edges += [
            shape.mesh.edges.new((a, b)) for a, b in zip(verts, verts[1:] + verts[:1])
        ]
    filled = bmesh.ops.triangle_fill(
        shape.mesh, use_beauty=True, use_dissolve=False, edges=edges
    )
    faces = [item for item in filled["geom"] if isinstance(item, bmesh.types.BMFace)]
    for face in faces:
        face.normal_update()
        if face.normal.y > 0:
            face.normal_flip()
    shape.finish(faces, "brick", (0.9, 0.9, 0.9), False)
    for number, middle in enumerate(places):
        for index in range(20):
            a = tau * (index + 0.5) / 20
            at = (
                middle + cos(a) * (radius + 0.13),
                -0.03,
                high + sin(a) * (radius + 0.13),
            )
            shape.block(
                "slab",
                (0.32 * radius / 0.95, 0.3, 0.27),
                at,
                (0, pi / 2 - a, 0),
                shade(shape, (0.78, 0.72, 0.63)),
                0.025,
                0.008,
            )
        shape.lathe(
            "brick",
            [(radius, 3.6), (radius, 2.4), (radius, 1.2), (radius, 0)],
            28,
            (middle, 3.6, high),
            (pi / 2, 0, 0),
            (0.8, 0.8, 0.8),
            False,
        )
        dark = (radius * 2.2, 0.1, radius * 2.2)
        shape.block("dark", dark, (middle, 3.6, high), bevel=0)
        side = 1 if middle > 0 else -1
        bars = grate(radius, side)
        bars.name = f"grate_{number}"
        bars.location = (middle + side * radius, 0.05, high)


def grate(radius: float, side: float) -> bpy.types.Object:
    """Bars for a round outlet. The origin is on the hinge, at the side `side` of the outlet."""
    shape = Shape(20)
    middle = -side * radius
    for index in range(7):
        x = (index - 3) * 0.26 * radius / 0.95
        tall = (radius**2 - x * x) ** 0.5
        bend = 0.1 if index == 4 else 0
        points = [
            (middle + x, 0, -tall),
            (middle + x + bend, -0.02, 0),
            (middle + x, 0, tall),
        ]
        shape.tube("iron", points, 0.032, 8, (0.85, 0.8, 0.75))
    for z in (-0.4, 0.4):
        wide = (radius**2 - z * z) ** 0.5
        points = [(middle - wide, 0, z), (middle + wide, 0, z)]
        shape.tube("iron", points, 0.027, 8, (0.85, 0.8, 0.75))
    return shape.object("grate")


def sewer_end() -> None:
    """A wall with a barred outlet. It closes the tunnel, and stands at the far edge of a piece."""
    shape = Shape(14)
    outlets(shape, [0], 0.95, 0.72)
    shape.object("wall")
    sill = Shape(15)
    sheet(
        sill,
        "water",
        [(-0.62, -0.1, 0), (0.62, -0.1, 0), (0.62, 3.5, 0), (-0.62, 3.5, 0)],
    )
    sheet(
        sill,
        "water",
        [(-0.6, -0.16, WATER), (0.6, -0.16, WATER), (0.62, -0.1, 0), (-0.62, -0.1, 0)],
    )
    sill.object("water")


def sewer_fork() -> None:
    """A wall with two barred outlets, for a choice between two ways."""
    shape = Shape(18)
    outlets(shape, [-1.2, 1.2], 0.85, 0.92)
    shape.object("wall")


def pipe_run() -> None:
    """Two pipes for the wall of the tunnel. The origin is on the wall."""
    shape = Shape(16)
    for z, radius, tint in (
        (0.0, 0.1, (0.95, 0.85, 0.75)),
        (0.27, 0.055, (0.75, 0.82, 0.75)),
    ):
        shape.tube(
            "iron", [(0.17, 0, z), (0.17, 2, z), (0.17, LENGTH, z)], radius, 14, tint
        )
        for y in (0.7, 2.7):
            for shift in (-0.045, 0.045):
                shape.lathe(
                    "iron",
                    [(radius * 1.5, -0.03), (radius * 1.55, 0), (radius * 1.5, 0.03)],
                    14,
                    (0.17, y + shift, z),
                    (pi / 2, 0, 0),
                    tint,
                )
    for y in (0.25, 2.1, 3.7):
        shape.block(
            "iron",
            (0.05, 0.07, 0.55),
            (0.02, y, 0.12),
            tint=(0.8, 0.75, 0.7),
            bevel=0.008,
        )
        shape.block(
            "iron",
            (0.22, 0.06, 0.035),
            (0.11, y, -0.115),
            tint=(0.8, 0.75, 0.7),
            bevel=0.006,
        )
    shape.object("pipes")
    wheel = Shape(17)
    rim = [(cos(tau * s / 20) * 0.15, sin(tau * s / 20) * 0.15, 0) for s in range(21)]
    wheel.tube("iron", rim, 0.017, 8, (0.85, 0.3, 0.22))
    for spoke in range(4):
        a = tau * spoke / 4
        wheel.tube(
            "iron",
            [(0, 0, 0), (cos(a) * 0.15, sin(a) * 0.15, 0)],
            0.012,
            6,
            (0.85, 0.3, 0.22),
        )
    wheel.lathe("iron", [(0.035, -0.12), (0.035, 0.02), (0.02, 0.03)], 10)
    handle = wheel.object("valve")
    handle.location, handle.rotation_euler = (0.38, 1.5, 0), (0, pi / 2, 0)


def ladder() -> None:
    """Rungs up to a round cover. The origin is on the wall, at the height of the walkway."""
    shape = Shape(18)
    for y in (-0.2, 0.2):
        shape.tube("iron", [(0.14, y, 0.1), (0.14, y, 1.5), (0.45, y, 2.55)], 0.022, 8)
        shape.block("iron", (0.16, 0.05, 0.05), (0.07, y, 0.5), bevel=0.008)
        shape.block("iron", (0.16, 0.05, 0.05), (0.07, y, 1.4), bevel=0.008)
    for index in range(8):
        z = 0.3 + index * 0.28
        x = 0.14 + max(z - 1.5, 0) * 0.295
        shape.tube("iron", [(x, -0.2, z), (x, 0.2, z)], 0.017, 8)
    shape.object("ladder")


def nest() -> None:
    """An egg sac on the wall. It is decoration."""
    egg, web, vein = (0.80, 0.70, 0.48), (0.62, 0.56, 0.44), (0.52, 0.26, 0.20)
    clay = Clay(0.013, spread=0.03)
    for index in range(17):
        a, far = index * 2.4, 0.105 * index**0.5
        size = 0.1 + 0.035 * sin(index * 1.9) ** 2
        at = (0.05 + 0.13 * (1 - far * 1.7), cos(a) * far, sin(a) * far * 1.25)
        clay.ball(
            "nest",
            (size * 0.85, size, size * 1.2),
            at,
            egg if index % 4 else vein,
            "wet",
            (sin(index) * 0.5, 0, 0),
            0.035,
        )
    for index in range(14):
        a = tau * index / 14 + 0.2 * sin(index * 5)
        far = 0.66 + 0.16 * sin(index * 2.7)
        points = [
            (0.1, cos(a) * 0.24, sin(a) * 0.3),
            (0.045, cos(a) * 0.45, sin(a) * 0.54),
            (0.0, cos(a) * far, sin(a) * far * 1.1),
        ]
        clay.tube("nest", points, [0.05, 0.02, 0.011], web, "wet", soft=0.07)
    prop("nest", clay, 3200)


def fungus() -> None:
    """Mushrooms that glow. They light the tunnel when it is clear. One is also a prize."""
    cap, stem = (0.30, 0.52, 0.48), (0.74, 0.76, 0.64)
    clay = Clay(0.0062, spread=0.008)
    glow = Shape(20)
    sizes = (
        (0, 0, 0.25, 0.1),
        (0.13, -0.05, 0.15, 0.07),
        (-0.115, -0.03, 0.18, 0.076),
        (0.045, -0.125, 0.09, 0.045),
        (-0.05, 0.1, 0.12, 0.05),
        (-0.09, -0.12, 0.06, 0.032),
    )
    clay.ball(
        "fungus",
        (0.17, 0.15, 0.018),
        (0, -0.02, 0.0),
        (0.25, 0.22, 0.17),
        "skin",
        soft=0.03,
    )
    for index, (x, y, tall, wide) in enumerate(sizes):
        lean = 0.3 * sin(index * 2.2)
        top = (x + lean * tall * 0.4, y - 0.1 * tall, tall)
        clay.tube(
            "fungus",
            [(x, y, 0), (x + lean * tall * 0.3, y, tall * 0.5), top],
            [wide * 0.24, wide * 0.15, wide * 0.15],
            stem,
            "skin",
            soft=0.02,
        )
        clay.ball(
            "fungus",
            (wide, wide, wide * 0.62),
            (top[0], top[1], tall - wide * 0.05),
            cap,
            "wet",
            (0.12, lean * 0.6, 0),
            0.01,
        )
        clay.ball(
            "fungus",
            (wide * 0.9, wide * 0.9, wide * 0.42),
            (top[0], top[1], tall - wide * 0.38),
            stem,
            "skin",
            (0.12, lean * 0.6, 0),
            0.006,
            True,
        )
        for gill in range(12):
            a = tau * gill / 12
            near, far = wide * 0.22, wide * 0.8
            glow.tube(
                "fungus",
                [
                    (
                        top[0] + cos(a) * near,
                        top[1] + sin(a) * near,
                        tall - wide * 0.06,
                    ),
                    (top[0] + cos(a) * far, top[1] + sin(a) * far, tall - wide * 0.14),
                ],
                [(wide * 0.012, wide * 0.05)] * 2,
                4,
            )
        for spot in range(5):
            a, out = spot * 2.4 + index, 0.35 + 0.1 * spot
            at = (
                top[0] + cos(a) * wide * out,
                top[1] + sin(a) * wide * out,
                tall - wide * 0.05 + wide * 0.62 * (1 - out * out) ** 0.5,
            )
            glow.ball("fungus", wide * 0.06, at, sides=6)
    prop("mushrooms", clay, 3600)
    glow.object("glow")


def rubble() -> None:
    """Bricks and stones that fell from the arch."""
    shape = Shape(21)
    for index in range(26):
        a, far = index * 2.4, 0.5 * (index / 26) ** 0.7
        small = index % 3 == 0
        size = (0.15, 0.13, 0.1) if small else (0.24 - 0.09 * (index % 2), 0.115, 0.08)
        turn = (
            shape.random.uniform(-0.5, 0.5),
            shape.random.uniform(-0.5, 0.5),
            index * 1.3,
        )
        at = (
            cos(a) * far,
            sin(a) * far,
            0.045 + 0.17 * (1 - far / 0.5) * (0.3 + index % 2),
        )
        tint = (0.70, 0.66, 0.58) if small else (0.74, 0.43, 0.31)
        shape.block("slab", size, at, turn, shade(shape, tint, 0.2), 0.016, 0.012)
    for index in range(30):
        a, far = index * 2.4 + 1, 0.25 + 0.4 * (index / 30)
        wide = shape.random.uniform(0.018, 0.05)
        shape.block(
            "slab",
            (wide, wide * 0.8, wide * 0.6),
            (cos(a) * far, sin(a) * far, wide * 0.25),
            (index, index * 2, index * 3),
            shade(shape, (0.70, 0.47, 0.36), 0.25),
            0.005,
            wide * 0.12,
        )
    shape.object("rubble")


# Things that both games use


def barrel() -> None:
    shape = Shape(22)
    staves = 14
    for index in range(staves):
        a = tau * index / staves
        rows = []
        for z, r in ((0, 0.25), (0.2, 0.3), (0.42, 0.318), (0.64, 0.3), (0.84, 0.25)):
            w = r * pi / staves * 0.97
            rows.append(
                [
                    (r - 0.025, -w, z),
                    (r, -w, z),
                    (r + 0.006, 0, z),
                    (r, w, z),
                    (r - 0.025, w, z),
                ]
            )
        faces = shape.rings(
            "wood", rows, shade(shape, (0.86, 0.75, 0.62)), smooth=False
        )
        shape.move(faces, shapes.place(turn=(0, 0, a)))
    for z in (0.04, 0.8):
        shape.lathe(
            "wood", [(0.24, z - 0.01), (0.24, z + 0.01)], 20, tint=(0.6, 0.5, 0.42)
        )
    for z, r in ((0.09, 0.281), (0.27, 0.317), (0.57, 0.317), (0.75, 0.281)):
        shape.lathe(
            "iron",
            [
                (r - 0.02, z - 0.026),
                (r, z - 0.026),
                (r + 0.002, z + 0.026),
                (r - 0.02, z + 0.026),
            ],
            24,
            tint=(0.9, 0.85, 0.8),
        )
    shape.object("barrel")


def crate() -> None:
    shape = Shape(23)
    for index in range(4):
        z = 0.09 + index * 0.155
        for side in (-1, 1):
            tint = shade(shape, (0.95, 0.85, 0.68))
            shape.block(
                "wood",
                (0.62, 0.03, 0.145),
                (0, side * 0.31, z),
                (0, 0, 0),
                tint,
                0.006,
                0.003,
                along=0,
            )
            shape.block(
                "wood",
                (0.03, 0.62, 0.145),
                (side * 0.31, 0, z),
                (0, 0, 0),
                tint,
                0.006,
                0.003,
                along=1,
            )
        shape.block(
            "wood",
            (0.64, 0.148, 0.03),
            (0, -0.235 + index * 0.157, 0.635),
            (0, 0, 0),
            shade(shape, (0.95, 0.85, 0.68)),
            0.006,
            0.003,
            along=0,
        )
    for x in (-1, 1):
        for y in (-1, 1):
            shape.block(
                "wood",
                (0.085, 0.085, 0.66),
                (x * 0.31, y * 0.31, 0.33),
                tint=(0.7, 0.6, 0.48),
                bevel=0.008,
            )
    for side in (-1, 1):
        shape.block(
            "wood",
            (0.72, 0.025, 0.08),
            (0, side * 0.335, 0.33),
            (0, side * 0.75, 0),
            (0.7, 0.6, 0.48),
            0.006,
            along=0,
        )
        shape.block(
            "wood",
            (0.025, 0.72, 0.08),
            (side * 0.335, 0, 0.33),
            (side * 0.75, 0, 0),
            (0.7, 0.6, 0.48),
            0.006,
            along=1,
        )
    shape.object("crate")


def splinters() -> None:
    """What is left of a barrel or a crate. The game throws each piece away from the shot."""
    for index in range(8):
        shape = Shape(24 + index)
        long = 0.18 + 0.05 * (index % 4)
        ring_a = [
            (-0.035, -0.01, 0),
            (0.035, -0.012, 0.02),
            (0.03, 0.012, 0),
            (-0.03, 0.01, 0.015),
        ]
        ring_b = [(x * 0.35, y * 0.7, z + long) for x, y, z in ring_a]
        shape.rings(
            "wood", [ring_a, ring_b], shade(shape, (0.95, 0.85, 0.7)), smooth=False
        )
        a = tau * index / 8
        piece = shape.object(f"splinter_{index}")
        piece.location = (cos(a) * 0.18, sin(a) * 0.18, 0.1 + 0.05 * (index % 3))
        piece.rotation_euler = (1.2 * sin(a), 1.2 * cos(a), a)


# Dungeon


def dungeon_floor() -> None:
    shape = Shape(31)
    rows = 5
    for row in range(rows):
        y = -CELL / 2 + (row + 0.5) * CELL / rows
        cuts = [-CELL / 2]
        while cuts[-1] < CELL / 2 - 1.3:
            cuts.append(cuts[-1] + shape.random.uniform(0.6, 1.05))
        cuts.append(CELL / 2)
        for a, b in zip(cuts, cuts[1:]):
            size = (b - a - 0.016, CELL / rows - 0.016, 0.24)
            at = ((a + b) / 2, y, -0.12 + shape.random.uniform(-0.016, 0.004))
            turn = (
                shape.random.uniform(-0.007, 0.007),
                shape.random.uniform(-0.007, 0.007),
                0,
            )
            shape.block(
                "slab", size, at, turn, shade(shape, (0.66, 0.62, 0.56)), 0.02, 0.006
            )
    sheet(
        shape,
        "slab",
        [(-2, -2, -0.07), (2, -2, -0.07), (2, 2, -0.07), (-2, 2, -0.07)],
        (0.25, 0.23, 0.21),
    )
    shape.object("floor")


def dungeon_ceiling() -> None:
    """The ceiling lies on height 0 and is placed on top of the walls."""
    shape = Shape(32)
    sheet(
        shape,
        "stone",
        [(-2, 2, 0), (2, 2, 0), (2, -2, 0), (-2, -2, 0)],
        (0.8, 0.78, 0.76),
    )
    for x in (-1.35, 0, 1.35):
        shape.block(
            "wood",
            (0.26, CELL, 0.26),
            (x, 0, -0.12),
            (0, 0, 0),
            shade(shape, (0.62, 0.54, 0.46)),
            0.02,
            0.006,
            along=1,
        )
    shape.object("ceiling")


def masonry(
    shape: Shape,
    x_low: float,
    x_high: float,
    z_low: float,
    z_high: float,
    deep: float = 0.4,
) -> None:
    """A wall between two edges, with stones that stand out from it."""
    size = (x_high - x_low, deep, z_high - z_low)
    faces = shape.block(
        "stone", size, ((x_low + x_high) / 2, deep / 2, (z_low + z_high) / 2), bevel=0
    )
    for face in faces:
        for loop in face.loops:
            x, y, z = loop.vert.co
            flat = (
                (y, z)
                if abs(face.normal.x) > 0.5
                else (x, y)
                if abs(face.normal.z) > 0.5
                else (x, z)
            )
            loop[shape.uv].uv = (flat[0] / 2.4, flat[1] / 2.4)
    for _ in range(round(size[0] * size[2] / 1.1)):
        wide, tall = shape.random.uniform(0.32, 0.6), shape.random.uniform(0.2, 0.32)
        if size[0] < wide + 0.1:
            continue
        x = shape.random.uniform(x_low + wide / 2, x_high - wide / 2)
        z = (
            z_low
            + tall / 2
            + round(shape.random.uniform(0, size[2] - tall - 0.05) / 0.4) * 0.4
        )
        if z + tall / 2 < z_high:
            shape.block(
                "slab",
                (wide, 0.12, tall),
                (x, -0.005, z),
                (0, 0, 0),
                shade(shape, (0.72, 0.66, 0.58)),
                0.03,
                0.012,
            )


def base(shape: Shape, x_low: float, x_high: float) -> None:
    """A low course of larger stones along the foot of the wall."""
    count = max(round((x_high - x_low) / 0.8), 1)
    for index in range(count):
        wide = (x_high - x_low) / count
        at = (x_low + (index + 0.5) * wide, 0.05, 0.17)
        shape.block(
            "slab",
            (wide - 0.012, 0.34, 0.34),
            at,
            (0, 0, 0),
            shade(shape, (0.62, 0.57, 0.5)),
            0.03,
            0.008,
        )


def dungeon_wall() -> None:
    shape = Shape(33)
    masonry(shape, -2, 2, 0, WALL)
    base(shape, -2, 2)
    shape.object("wall")


def dungeon_niche() -> None:
    """A wall with an alcove. Its near edge hides one side of it until the player leans."""
    shape = Shape(34)
    half, low, high, deep = 0.65, 0.75, 2.1, 0.75
    masonry(shape, -2, -half, 0, WALL)
    masonry(shape, half, 2, 0, WALL)
    masonry(shape, -half, half, 0, low)
    masonry(shape, -half, half, high, WALL)
    shape.block(
        "stone",
        (half * 2 + 0.2, 0.1, high - low + 0.2),
        (0, deep + 0.05, (low + high) / 2),
        tint=(0.8, 0.8, 0.8),
        bevel=0,
    )
    for side in (-1, 1):
        shape.block(
            "stone",
            (0.1, deep, high - low + 0.1),
            (side * (half + 0.05), deep / 2 + 0.05, (low + high) / 2),
            tint=(0.9, 0.9, 0.9),
            bevel=0,
        )
        shape.block(
            "slab",
            (0.22, 0.34, high - low),
            (side * (half + 0.09), 0.06, (low + high) / 2),
            tint=shade(shape, (0.8, 0.74, 0.65)),
            bevel=0.03,
        )
    shape.block(
        "slab",
        (half * 2 + 0.5, deep + 0.15, 0.14),
        (0, deep / 2 - 0.07, low),
        tint=(0.8, 0.74, 0.65),
        bevel=0.03,
    )
    shape.block(
        "slab",
        (half * 2 + 0.5, deep + 0.05, 0.24),
        (0, deep / 2 - 0.05, high + 0.1),
        tint=(0.8, 0.74, 0.65),
        bevel=0.03,
    )
    base(shape, -2, 2)
    shape.object("wall")
    empty("prize", (0, 0.35, low + 0.07))


DOOR = 0.95
DOOR_TOP = 1.45


def dungeon_doorway() -> None:
    """An arch, 1.9 m wide and 2.4 m high, that leads to the next room."""
    shape = Shape(35)
    masonry(shape, -2, -DOOR - 0.02, 0, WALL)
    masonry(shape, DOOR + 0.02, 2, 0, WALL)
    steps = 14
    curve = [
        (-DOOR * cos(pi * s / steps), DOOR_TOP + DOOR * sin(pi * s / steps))
        for s in range(steps + 1)
    ]
    for a, b in zip(curve, curve[1:]):
        for y, flip in ((0.0, False), (0.4, True)):
            corners = [
                (a[0], y, a[1]),
                (b[0], y, b[1]),
                (b[0], y, WALL),
                (a[0], y, WALL),
            ]
            face = sheet(shape, "stone", corners[::-1] if flip else corners, (1, 1, 1))
            for loop in face.loops:
                loop[shape.uv].uv = (loop.vert.co.x / 2.4, loop.vert.co.z / 2.4)
    stones = 11
    for index in range(stones):
        lean = pi * (index + 0.5) / stones
        at = (
            -cos(lean) * (DOOR + 0.1),
            0.2,
            DOOR_TOP + sin(lean) * (DOOR + 0.1),
        )
        key = 0.07 if index == stones // 2 else 0
        shape.block(
            "slab",
            (0.295, 0.6 + key, 0.3 + key),
            at,
            (0, lean - pi / 2, 0),
            shade(shape, (0.8, 0.74, 0.65)),
            0.028,
            0.008,
        )
    for side in (-1, 1):
        for index in range(4):
            tall = DOOR_TOP / 4
            wide = 0.34 if index % 2 else 0.27
            at = (side * (DOOR + wide / 2 - 0.04), 0.2, tall * (index + 0.5))
            shape.block(
                "slab",
                (wide, 0.6, tall - 0.012),
                at,
                (0, 0, 0),
                shade(shape, (0.8, 0.74, 0.65)),
                0.028,
                0.008,
            )
        base(shape, *sorted((side * 2, side * (DOOR + 0.3))))
    shape.object("wall")


def dungeon_door() -> None:
    """Two leaves for the doorway. Turn `leaf_left` and `leaf_right` about their upright axis."""
    for name, side in (("left", -1), ("right", 1)):
        shape = Shape(36 + side)
        for index in range(4):
            wide = DOOR / 4
            x = wide * (index + 0.5)
            tall = DOOR_TOP + (max(DOOR**2 - (DOOR - x) ** 2, 0)) ** 0.5 - 0.03
            shape.block(
                "wood",
                (wide - 0.008, 0.07, tall),
                (-side * x, 0, tall / 2 + 0.01),
                (0, 0, 0),
                shade(shape, (0.72, 0.6, 0.48)),
                0.01,
                0.003,
            )
        for z in (0.35, 1.5):
            shape.block(
                "iron",
                (DOOR * 0.86, 0.1, 0.075),
                (-side * DOOR * 0.45, 0, z),
                bevel=0.01,
            )
            for index in range(4):
                for front in (-1, 1):
                    shape.ball(
                        "iron",
                        0.022,
                        (-side * (0.13 + index * 0.22), front * 0.052, z),
                        sides=6,
                    )
        hoop = [
            (
                -side * (DOOR - 0.13) + 0.07 * cos(tau * s / 14),
                -0.075,
                0.98 + 0.07 * sin(tau * s / 14),
            )
            for s in range(15)
        ]
        shape.tube("iron", hoop, 0.012, 6)
        leaf = shape.object(f"leaf_{name}")
        leaf.location = (side * DOOR, 0.2, 0)


def dungeon_gate() -> None:
    """A portcullis for the doorway. Move `gate` up to open it."""
    shape = Shape(38)
    for index in range(7):
        x = (index - 3) * 0.29
        shape.block(
            "iron", (0.055, 0.055, 2.5), (x, 0, 1.37), tint=(0.9, 0.85, 0.8), bevel=0.01
        )
        shape.rings(
            "iron",
            [
                [
                    (x + a, b, 0.12)
                    for a, b in (
                        (-0.03, -0.03),
                        (0.03, -0.03),
                        (0.03, 0.03),
                        (-0.03, 0.03),
                    )
                ],
                [
                    (x + a, b, 0.0)
                    for a, b in (
                        (-0.003, -0.003),
                        (0.003, -0.003),
                        (0.003, 0.003),
                        (-0.003, 0.003),
                    )
                ],
            ],
            smooth=False,
        )
    for index in range(6):
        shape.block(
            "iron",
            (2.0, 0.075, 0.05),
            (0, 0, 0.35 + index * 0.41),
            tint=(0.8, 0.72, 0.65),
            bevel=0.01,
        )
    gate = shape.object("gate")
    gate.location = (0, 0.2, 0)


def dungeon_column() -> None:
    shape = Shape(39)
    shape.block(
        "slab",
        (0.78, 0.78, 0.24),
        (0, 0, 0.12),
        tint=(0.72, 0.66, 0.58),
        bevel=0.035,
        wear=0.008,
    )
    turned = [(0.36, 0.24), (0.37, 0.3), (0.31, 0.36), (0.29, 0.42)]
    turned += [
        (0.285, 1.2),
        (0.292, 1.21),
        (0.28, 1.23),
        (0.278, 2.05),
        (0.285, 2.06),
        (0.273, 2.08),
        (0.265, 2.66),
    ]
    turned += [(0.3, 2.7), (0.31, 2.76), (0.37, 2.86), (0.38, 2.92)]
    shape.lathe("slab", turned, 20, tint=(0.8, 0.74, 0.66))
    shape.block(
        "slab",
        (0.84, 0.84, 0.28),
        (0, 0, 3.06),
        tint=(0.72, 0.66, 0.58),
        bevel=0.035,
        wear=0.008,
    )
    shape.object("column")


def dungeon_stairs() -> None:
    """Stairs down to the next floor, through a hole in the wall side of a cell."""
    shape = Shape(40)
    steps = 9
    for index in range(steps):
        at = (0, 0.2 + index * 0.34, -0.1 - index * 0.2)
        shape.block(
            "slab",
            (1.9, 0.38, 0.22),
            at,
            (0, 0, 0),
            shade(shape, (0.74, 0.68, 0.6)),
            0.025,
            0.01,
        )
    for side in (-1, 1):
        shape.block(
            "stone",
            (0.3, 3.4, 5.6),
            (side * 1.1, 1.7, 0.4),
            tint=(0.9, 0.9, 0.9),
            bevel=0,
        )
    shape.block(
        "stone", (2.4, 3.4, 0.3), (0, 1.75, 1.75), (-0.53, 0, 0), (0.9, 0.9, 0.9), 0
    )
    shape.block("dark", (2.4, 0.1, 5), (0, 3.4, -0.6), bevel=0)
    shape.object("stairs")


def dungeon_spikes() -> None:
    """A trap for a cell. Move `spikes` between 0, which is out, and 0.6 m below, which is in."""
    shape = Shape(41)
    for index in range(16):
        x, y = (index % 4 - 1.5) * 0.42, (index // 4 - 1.5) * 0.42
        shape.lathe(
            "steel",
            [(0.035, 0), (0.032, 0.3), (0.002, 0.55)],
            8,
            (x, y, 0),
            tint=(0.85, 0.82, 0.8),
        )
    shape.object("spikes")
    plate = Shape(42)
    for x in (-0.88, 0.88):
        plate.block("iron", (0.12, 1.88, 0.05), (x, 0, 0.012), bevel=0.012)
        plate.block("iron", (1.64, 0.12, 0.05), (0, x, 0.012), bevel=0.012)
    for index in range(16):
        x, y = (index % 4 - 1.5) * 0.42, (index // 4 - 1.5) * 0.42
        plate.lathe("dark", [(0.06, 0.004), (0.06, 0.012)], 10, (x, y, 0))
        plate.lathe(
            "iron",
            [(0.06, 0.004), (0.08, 0.004), (0.078, 0.02), (0.06, 0.02)],
            10,
            (x, y, 0),
            caps=False,
        )
    plate.object("plate")


def brazier() -> None:
    """An unlit fire bowl. The game shows `coals` when the room is clear."""
    shape = Shape(43)
    for index in range(3):
        a = tau * index / 3 + pi / 2
        points = [
            (cos(a) * 0.3, sin(a) * 0.3, 0),
            (cos(a) * 0.12, sin(a) * 0.12, 0.45),
            (cos(a) * 0.25, sin(a) * 0.25, 0.88),
        ]
        shape.tube("iron", points, 0.021, 8)
    shape.lathe("iron", [(0.13, 0.42), (0.14, 0.44), (0.13, 0.46)], 16)
    bowl = [
        (0.05, 0.62),
        (0.2, 0.68),
        (0.31, 0.8),
        (0.345, 0.9),
        (0.365, 0.9),
        (0.365, 0.93),
        (0.325, 0.93),
        (0.28, 0.83),
        (0.1, 0.78),
    ]
    shape.lathe("iron", bowl, 22, tint=(0.9, 0.85, 0.8))
    for index in range(9):
        a, far = index * 2.4, 0.075 * index**0.5
        shape.ball(
            "plain",
            (0.08, 0.07, 0.055),
            (cos(a) * far, sin(a) * far, 0.86),
            (0.13, 0.115, 0.11),
            (0, 0, a),
            7,
        )
    shape.object("brazier")
    coals = Shape(44)
    for index in range(9):
        a, far = index * 2.4 + 0.5, 0.075 * index**0.5
        coals.ball(
            "ember",
            (0.06, 0.05, 0.05),
            (cos(a) * far, sin(a) * far, 0.88),
            turn=(0, 0, a),
            sides=7,
        )
    coals.object("coals")
    empty("flame", (0, 0, 1.05))


def pot() -> None:
    shape = Shape(45)
    outline = [
        (0.1, 0.0),
        (0.115, 0.01),
        (0.19, 0.12),
        (0.215, 0.22),
        (0.19, 0.32),
        (0.115, 0.4),
        (0.1, 0.43),
        (0.135, 0.465),
        (0.14, 0.48),
        (0.115, 0.48),
        (0.085, 0.44),
        (0.085, 0.36),
    ]
    shape.lathe("plain", outline, 20, tint=(0.66, 0.40, 0.27))
    for z, r in ((0.2, 0.2145), (0.25, 0.2135)):
        shape.lathe(
            "plain",
            [
                (r - 0.01, z - 0.012),
                (r + 0.003, z - 0.012),
                (r + 0.002, z + 0.012),
                (r - 0.012, z + 0.012),
            ],
            20,
            tint=(0.86, 0.78, 0.62),
        )
    shape.object("pot")


def shards() -> None:
    """What is left of a pot. The game throws each piece away from the shot."""
    for index in range(7):
        shape = Shape(46 + index)
        a, high = tau * index / 7, 0.08 + 0.13 * (index % 3)
        corners = 5
        inner: list[bmesh.types.BMVert] = []
        outer: list[bmesh.types.BMVert] = []
        for corner in range(corners):
            b = tau * corner / corners
            far = 0.065 + 0.03 * ((corner * 3 + index) % 4) / 3
            across, up = cos(b) * far, sin(b) * far
            for store, radius in ((inner, 0.185), (outer, 0.21)):
                store.append(
                    (cos(across / 0.2) * radius - 0.2, sin(across / 0.2) * radius, up)
                )
        shape.rings("plain", [inner, outer], (0.66, 0.40, 0.27), smooth=False)
        piece = shape.object(f"shard_{index}")
        piece.location, piece.rotation_euler = (
            (cos(a) * 0.2, sin(a) * 0.2, high),
            (0, 0, a),
        )


def pedestal() -> None:
    """Holds one of the prizes that the player picks from between rooms."""
    shape = Shape(53)
    shape.block(
        "slab",
        (0.7, 0.7, 0.16),
        (0, 0, 0.08),
        tint=(0.72, 0.66, 0.58),
        bevel=0.03,
        wear=0.006,
    )
    shape.block(
        "slab",
        (0.46, 0.46, 0.66),
        (0, 0, 0.48),
        tint=(0.82, 0.76, 0.67),
        bevel=0.03,
        wear=0.006,
    )
    shape.block(
        "slab",
        (0.64, 0.64, 0.13),
        (0, 0, 0.86),
        tint=(0.72, 0.66, 0.58),
        bevel=0.03,
        wear=0.006,
    )
    shape.object("pedestal")
    empty("prize", (0, 0, 0.925))


def sarcophagus() -> None:
    """A tomb. Slide `lid` to the side to let a skeleton out."""
    shape = Shape(54)
    for side in (-1, 1):
        shape.block(
            "slab",
            (0.13, 2.1, 0.62),
            (side * 0.41, 0, 0.47),
            tint=(0.78, 0.72, 0.64),
            bevel=0.02,
        )
        shape.block(
            "slab",
            (0.7, 0.13, 0.62),
            (0, side * 0.985, 0.47),
            tint=(0.78, 0.72, 0.64),
            bevel=0.02,
        )
        for index in range(4):
            shape.block(
                "slab",
                (0.05, 0.36, 0.4),
                (side * 0.48, (index - 1.5) * 0.49, 0.47),
                tint=(0.66, 0.6, 0.53),
                bevel=0.02,
            )
        shape.block(
            "slab",
            (0.34, 0.05, 0.4),
            (0, side * 1.055, 0.47),
            tint=(0.66, 0.6, 0.53),
            bevel=0.02,
        )
    shape.block(
        "slab", (1.08, 2.26, 0.17), (0, 0, 0.085), tint=(0.7, 0.64, 0.56), bevel=0.03
    )
    shape.block("dark", (0.7, 1.86, 0.04), (0, 0, 0.2), bevel=0)
    shape.object("tomb")
    lid = Shape(55)
    lid.block(
        "slab", (1.04, 2.2, 0.13), (0, 0, 0.065), tint=(0.8, 0.74, 0.66), bevel=0.035
    )
    lid.block(
        "slab", (0.78, 1.94, 0.07), (0, 0, 0.16), tint=(0.8, 0.74, 0.66), bevel=0.03
    )
    lid.block(
        "slab", (0.12, 1.3, 0.06), (0, 0, 0.215), tint=(0.86, 0.8, 0.71), bevel=0.02
    )
    lid.block(
        "slab", (0.46, 0.12, 0.06), (0, 0.32, 0.215), tint=(0.86, 0.8, 0.71), bevel=0.02
    )
    cover = lid.object("lid")
    cover.location = (0, 0, 0.78)


def banner() -> None:
    """Hangs on a wall. The origin is at the middle of its rod."""
    shape = Shape(56)
    shape.tube("wood", [(-0.5, -0.1, 0), (0.5, -0.1, 0)], 0.022, 8, (0.7, 0.6, 0.5))
    for side in (-1, 1):
        shape.ball("gold", 0.04, (side * 0.52, -0.1, 0), (0.8, 0.75, 0.7), sides=10)
        shape.block("iron", (0.03, 0.12, 0.03), (side * 0.4, -0.05, 0), bevel=0.005)
    columns, rows = 12, 12
    grid = []
    for row in range(rows + 1):
        z = -1.5 * row / rows
        line = []
        for column in range(columns + 1):
            x = (column / columns - 0.5) * 0.84
            point = z - 0.22 * (1 - abs(x) / 0.42) * row / rows
            wave = 0.035 * sin(column * 1.5 + row * 0.35) * (0.3 + 0.7 * row / rows)
            line.append(shape.mesh.verts.new((x, -0.12 + wave, point)))
        grid.append(line)
    cloth: Faces = []
    trim: Faces = []
    for row in range(rows):
        for column in range(columns):
            a, b = grid[row], grid[row + 1]
            face = shape.mesh.faces.new(
                (b[column], b[column + 1], a[column + 1], a[column])
            )
            edge = column in (0, columns - 1) or row == rows - 1
            (trim if edge else cloth).append(face)
    shape.finish(cloth, "cloth", (0.46, 0.13, 0.13), True)
    shape.finish(trim, "cloth", (0.80, 0.62, 0.32), True)
    shape.object("banner")


def bones() -> None:
    old, brown = (0.80, 0.73, 0.58), (0.56, 0.47, 0.34)
    clay = Clay(0.0065, spread=0.008)
    for index in range(11):
        a, far = index * 2.4, 0.13 + 0.024 * index
        middle = Vector((cos(a) * far, sin(a) * far, 0.022 + 0.022 * (index % 3)))
        along = Vector((cos(a * 1.7), sin(a * 1.7), 0.1 * (index % 2))) * (
            0.09 + 0.022 * (index % 4)
        )
        thick = 0.0105 + 0.002 * (index % 3)
        points = [middle + along * s for s in (-1, -0.75, 0, 0.75, 1)]
        clay.tube(
            "bones",
            points,
            [thick * s for s in (1.5, 1, 0.85, 1, 1.4)],
            [brown, old, old, brown, brown],
            "bone",
            soft=0.006,
        )
        side = along.cross(Vector((0, 0, 1))).normalized() * thick
        for end in (points[0], points[-1]):
            for sign in (1, -1):
                clay.ball(
                    "bones", thick * 1.35, end + side * sign, old, "bone", soft=0.006
                )
    for index in range(5):
        curve = [
            (
                -0.13 + index * 0.034 + 0.05 * sin(b),
                0.15 + 0.1 * cos(b),
                0.02 + 0.085 * sin(b),
            )
            for b in (0.1, 0.8, 1.5, 2.2, 2.9)
        ]
        clay.tube("bones", curve, 0.0085, old, "bone", soft=0.004)
    clay.frame = shapes.place((0.03, -0.1, 0.012), (-0.18, 0.22, 0.25))
    cranium(clay, "bones", old)
    prop("bones", clay, 6500, 1024)


def heart() -> None:
    """Restores health."""
    red = (0.78, 0.10, 0.12)
    clay = Clay(0.0075, spread=0.02)
    for side in (1, -1):
        clay.ball(
            "heart",
            (0.092, 0.075, 0.09),
            (side * 0.07, 0, 0.27),
            red,
            "gel",
            (0, side * -0.5, 0),
            0.03,
        )
        clay.tube(
            "heart",
            [(side * 0.075, 0, 0.25), (side * 0.035, 0, 0.13), (0, 0, 0.05)],
            [0.075, 0.05, 0.016],
            red,
            "gel",
            soft=0.05,
        )
    prop("heart", clay, 1400)


def potion() -> None:
    shape = Shape(59)
    shape.lathe(
        "glass",
        [
            (0.06, 0),
            (0.105, 0.02),
            (0.125, 0.085),
            (0.1, 0.15),
            (0.045, 0.19),
            (0.04, 0.25),
            (0.055, 0.265),
            (0.05, 0.28),
        ],
        20,
        tint=(0.24, 0.42, 0.78),
    )
    shape.lathe(
        "wood", [(0.035, 0.27), (0.04, 0.32), (0.03, 0.33)], 12, tint=(0.95, 0.85, 0.7)
    )
    shape.lathe("gold", [(0.046, 0.195), (0.053, 0.2), (0.046, 0.21)], 16)
    shape.object("potion")


def key() -> None:
    shape = Shape(60)
    hoop = [
        (0.075 * cos(tau * s / 20), 0, 0.33 + 0.075 * sin(tau * s / 20))
        for s in range(21)
    ]
    shape.tube("gold", hoop, 0.017, 8)
    shape.tube("gold", [(0, 0, 0.26), (0, 0, 0.02)], 0.017, 10)
    shape.lathe("gold", [(0.028, 0.235), (0.03, 0.25), (0.028, 0.265)], 12)
    for z, long in ((0.045, 0.085), (0.1, 0.065)):
        shape.block("gold", (long, 0.022, 0.032), (long / 2, 0, z), bevel=0.004)
    shape.object("key")


def coin() -> None:
    shape = Shape(61)
    shape.lathe(
        "gold",
        [(0.105, -0.012), (0.115, -0.01), (0.115, 0.01), (0.105, 0.012), (0.09, 0.006)],
        24,
        (0, 0, 0.12),
        (pi / 2, 0, 0),
    )
    shape.block("gold", (0.04, 0.03, 0.09), (0, 0, 0.12), bevel=0.01)
    shape.object("coin")


def scroll() -> None:
    """An upgrade for the rest of the run."""
    shape = Shape(62)
    shape.block(
        "cloth", (0.3, 0.012, 0.3), (0, 0, 0.2), tint=(0.88, 0.80, 0.62), bevel=0.003
    )
    for z in (0.04, 0.36):
        shape.tube(
            "cloth", [(-0.16, 0, z), (0.16, 0, z)], 0.034, 12, (0.84, 0.75, 0.56)
        )
        for side in (-1, 1):
            shape.tube(
                "wood",
                [(side * 0.16, 0, z), (side * 0.205, 0, z)],
                [0.018, 0.024],
                8,
                (0.7, 0.45, 0.35),
            )
    shape.object("scroll")


SEWER = {
    "straight": sewer_straight,
    "pipes": sewer_pipes,
    "passage": sewer_passage,
    "end": sewer_end,
    "fork": sewer_fork,
    "pipe_run": pipe_run,
    "ladder": ladder,
    "nest": nest,
    "fungus": fungus,
    "rubble": rubble,
    "barrel": barrel,
    "crate": crate,
    "splinters": splinters,
}
DUNGEON = {
    "floor": dungeon_floor,
    "ceiling": dungeon_ceiling,
    "wall": dungeon_wall,
    "niche": dungeon_niche,
    "doorway": dungeon_doorway,
    "door": dungeon_door,
    "gate": dungeon_gate,
    "column": dungeon_column,
    "stairs": dungeon_stairs,
    "spikes": dungeon_spikes,
    "brazier": brazier,
    "pot": pot,
    "shards": shards,
    "barrel": barrel,
    "crate": crate,
    "splinters": splinters,
    "pedestal": pedestal,
    "sarcophagus": sarcophagus,
    "banner": banner,
    "bones": bones,
    "heart": heart,
    "potion": potion,
    "key": key,
    "coin": coin,
    "scroll": scroll,
}
