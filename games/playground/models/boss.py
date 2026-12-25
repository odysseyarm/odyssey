"""The boss of the dungeon. It faces the player, which is -Y here."""

from collections.abc import Sequence
from math import acos, cos, pi, sin, tau

import numpy as np
from mathutils import Euler, Matrix, Vector

from creatures import SIDES, drop, ease, swing
from flesh import Clay
from kinds import Array, Point, Pose, Weights
from shapes import Rig, Shape, place

IRON = (0.92, 0.89, 0.86)
HIDDEN = (0.001, 0.001, 0.001)


def around(clay: Clay, center: Point, along: Point, count: int) -> tuple[Array, Array]:
    """Points on a loop around a body, at equal distances, and the way out of the body at each."""
    middle, ahead = Vector(center), Vector(along).normalized()
    ways = [
        ahead * cos(tau * s / 96) + Vector((0, sin(tau * s / 96), 0)) for s in range(97)
    ]
    ways = np.array(ways, np.float32)
    far = np.full(len(ways), 1.3, np.float32)
    for _ in range(60):
        far -= clay.field(np.array(middle, np.float32) + ways * far[:, None]) * 0.8
    spots = np.array(middle) + ways * far[:, None]
    walked = np.concatenate(
        [[0], np.cumsum(np.linalg.norm(np.diff(spots, axis=0), axis=1))]
    )
    even = np.linspace(0, walked[-1], count + 1)
    spots = np.stack([np.interp(even, walked, spots[:, i]) for i in range(3)], 1)
    return spots, clay.normals(spots.astype(np.float32))


def chain(shape: Shape, spots: Array, outs: Array, tint: Point) -> None:
    """Links along a closed loop. Every other link stands on its edge."""
    for index in range(len(spots) - 1):
        first, last = Vector(spots[index]), Vector(spots[index + 1])
        ahead = (last - first).normalized()
        out = Vector(outs[index])
        out = (out - ahead * out.dot(ahead)).normalized()
        side = ahead.cross(out)
        across = side if index % 2 else (side * 0.35 + out).normalized()
        middle = (first + last) / 2 + out * 0.022
        long = (last - first).length * 0.72
        ring = [
            middle
            + ahead * (long * cos(tau * s / 10))
            + across * (0.031 * sin(tau * s / 10))
            for s in range(11)
        ]
        shape.tube("iron", ring, 0.0115, 6, tint)


def padlock(shape: Shape) -> None:
    """A brass lock, 0.2 m tall, that hangs from its shackle. The keyhole faces -Y."""
    shape.tube(
        "steel",
        [
            (0.052 * cos(pi * s / 8), 0, 0.03 + 0.062 * sin(pi * s / 8))
            for s in range(9)
        ],
        0.0125,
        8,
    )
    shape.block("gold", (0.165, 0.062, 0.14), (0, 0, -0.045), bevel=0.018)
    shape.block("iron", (0.176, 0.05, 0.024), (0, 0, 0.012), tint=IRON, bevel=0.006)
    shape.lathe(
        "iron",
        [(0.034, 0), (0.034, 0.008), (0.028, 0.012)],
        16,
        (0, -0.03, -0.045),
        (pi / 2, 0, 0),
        (0.7, 0.66, 0.62),
    )
    shape.ball("dark", (0.0125, 0.006, 0.0125), (0, -0.042, -0.036), sides=10)
    shape.block("dark", (0.011, 0.008, 0.034), (0, -0.042, -0.056), bevel=0.002)


def giant_key(shape: Shape) -> None:
    """A key, 1.5 m long, that is held under its bow. Its bit is the head of a mace."""
    shape.tube(
        "iron",
        [(0, 0, z) for z in (0.17, 0.1, -0.12, -0.2, -0.95, -1.1)],
        [0.034, 0.028, 0.028, 0.034, 0.034, 0.03],
        12,
        IRON,
    )
    for z in (0.13, -0.17, -0.24, -0.72):
        shape.lathe(
            "iron",
            [(0.036, -0.018), (0.056, -0.01), (0.056, 0.01), (0.036, 0.018)],
            14,
            (0, 0, z),
            tint=(0.8, 0.76, 0.72),
        )
    for x, z in ((0, 0.4), (-0.115, 0.25), (0.115, 0.25)):
        ring = [
            (x + 0.092 * cos(tau * s / 18), 0, z + 0.092 * sin(tau * s / 18))
            for s in range(19)
        ]
        shape.tube("iron", ring, 0.024, 8, IRON)
    for side in (1, -1):
        shape.block(
            "iron", (0.3, 0.075, 0.09), (side * 0.165, 0, -0.8), tint=IRON, bevel=0.014
        )
        shape.block(
            "iron", (0.24, 0.075, 0.08), (side * 0.14, 0, -0.93), tint=IRON, bevel=0.014
        )
        shape.block(
            "iron", (0.3, 0.075, 0.1), (side * 0.165, 0, -1.05), tint=IRON, bevel=0.014
        )
        for z in (-0.8, -1.05):
            shape.block(
                "steel",
                (0.03, 0.085, 0.1),
                (side * 0.312, 0, z),
                bevel=0.008,
            )


def lantern(shape: Shape, glow: Shape) -> None:
    """An iron lantern, 0.5 m tall, that hangs from the origin."""
    bail = [
        (0.13 * sin(a), 0, -0.13 + 0.13 * cos(a))
        for a in (-1.57, -1.0, -0.5, 0, 0.5, 1.0, 1.57)
    ]
    shape.tube("iron", bail, 0.0095, 8, IRON)
    shape.lathe(
        "iron",
        [
            (0.165, -0.2),
            (0.17, -0.185),
            (0.115, -0.13),
            (0.06, -0.1),
            (0.045, -0.075),
            (0.012, -0.065),
        ],
        8,
        tint=IRON,
    )
    shape.lathe(
        "iron",
        [(0.11, -0.52), (0.15, -0.505), (0.15, -0.47), (0.12, -0.455)],
        8,
        tint=IRON,
    )
    for index in range(8):
        a = tau * index / 8
        shape.tube(
            "iron",
            [(0.128 * cos(a), 0.128 * sin(a), z) for z in (-0.48, -0.19)],
            0.0095,
            6,
            IRON,
        )
    ring = [
        (0.131 * cos(tau * s / 16), 0.131 * sin(tau * s / 16), -0.335)
        for s in range(17)
    ]
    shape.tube("iron", ring, 0.008, 6, IRON)
    glow.lathe(
        "ember",
        [(0.05, -0.45), (0.07, -0.4), (0.058, -0.33), (0.03, -0.27), (0.005, -0.23)],
        10,
    )


def jailer() -> None:
    """An ogre, 2.6 m tall, whose head is locked in a cage. It fights with a giant key.

    Every clip holds every joint. The game frees `lock_0` to `lock_2`, `cage` and `glow` from
    the clips before it moves them.
    """
    rig = Rig("jailer")
    hide, dark, pale = (0.60, 0.63, 0.47), (0.41, 0.43, 0.34), (0.78, 0.74, 0.58)
    nail, leather = (0.72, 0.62, 0.42), (0.40, 0.25, 0.16)

    rig.joint("hips", None, (0, 0.06, 0.98))
    rig.joint("belly", "hips", (0, 0.08, 1.12))
    rig.joint("chest", "belly", (0, 0.1, 1.6))
    rig.joint("head", "chest", (0, -0.16, 2.17))
    rig.joint("jaw", "head", (0, -0.3, 2.23))
    clay = rig.clay(0.0165, bend=0.05, spread=0.028)
    clay.ball("hips", (0.35, 0.27, 0.24), (0, 0.06, 0.98), dark, "hide", soft=0.1)
    clay.ball("belly", (0.46, 0.42, 0.4), (0, -0.05, 1.27), pale, "hide", soft=0.12)
    clay.ball(
        "belly",
        (0.028, 0.03, 0.034),
        (0, -0.472, 1.22),
        dark,
        "hide",
        soft=0.03,
        cut=True,
    )
    clay.ball("chest", (0.5, 0.34, 0.36), (0, 0.06, 1.84), hide, "hide", soft=0.12)
    clay.ball("chest", (0.44, 0.27, 0.25), (0, 0.2, 2.1), dark, "hide", soft=0.12)
    clay.tube(
        "chest",
        [(0, 0.05, 2.08), (0, -0.2, 2.2)],
        [0.22, 0.16],
        hide,
        "hide",
        soft=0.1,
    )
    for index in range(5):
        clay.ball(
            "chest" if index > 1 else "belly",
            (0.05, 0.04, 0.05),
            (
                0,
                0.4 + 0.075 * sin(index * 0.8) - 0.02 * (index == 0),
                1.5 + index * 0.16,
            ),
            dark,
            "hide",
            soft=0.06,
        )

    grips = {
        "right": ((-0.8, -0.27, 0.9), Vector((0, sin(-0.7), -cos(0.7)))),
        "left": ((0.8, -0.27, 0.9), Vector((0, -1, 0))),
    }
    for name, side in SIDES:
        clay.ball(
            "chest",
            (0.25, 0.1, 0.15),
            (side * 0.2, -0.17, 1.86),
            hide,
            "hide",
            (0.25, side * 0.15, side * 0.25),
            0.1,
        )
        clay.ball(
            "belly",
            (0.13, 0.2, 0.13),
            (side * 0.34, 0.02, 1.18),
            hide,
            "hide",
            soft=0.08,
        )

        arm, fore = f"arm_{name}", f"forearm_{name}"
        rig.joint(arm, "chest", (side * 0.54, 0.08, 2.02))
        rig.joint(fore, arm, (side * 0.79, 0.09, 1.46))
        clay.ball(
            arm, (0.22, 0.23, 0.23), (side * 0.57, 0.08, 1.99), hide, "hide", soft=0.1
        )
        clay.tube(
            arm,
            [(side * 0.6, 0.08, 1.96), (side * 0.78, 0.09, 1.47)],
            [0.165, 0.125],
            hide,
            "hide",
            soft=0.06,
        )
        clay.ball(
            arm,
            (0.125, 0.14, 0.2),
            (side * 0.68, 0.02, 1.74),
            hide,
            "hide",
            (0, side * -0.35, 0),
            0.06,
        )
        clay.ball(
            fore,
            (0.075, 0.07, 0.08),
            (side * 0.79, 0.17, 1.44),
            dark,
            "hide",
            soft=0.06,
        )
        clay.tube(
            fore,
            [
                (side * 0.79, 0.09, 1.46),
                (side * 0.81, -0.03, 1.25),
                (side * 0.8, -0.2, 1.0),
            ],
            [0.12, 0.158, 0.092],
            [hide, dark, hide],
            "hide",
            soft=0.05,
        )
        middle, axis = Vector(grips[name][0]), grips[name][1]
        clay.ball(
            fore,
            (0.095, 0.11, 0.09),
            tuple(middle + Vector((side * 0.045, 0.01, 0.035))),
            hide,
            "hide",
            soft=0.04,
        )
        # The fingers close around the thing in the hand, from the outside over the front.
        out = Vector((side, 0, 0))
        front = axis.cross(out).normalized()
        if front.y > 0 or (abs(front.y) < 0.1 and front.z > 0):
            front = -front
        nails = Shape(8)
        for finger in range(5):
            thumb = finger == 4
            shift = axis * (0.0 if thumb else (finger - 1.5) * 0.053)
            turns = (2.6, 3.4, 4.2) if thumb else (-0.5, 0.6, 1.7, 2.7)
            far = 0.088 if thumb else 0.075
            curl = [
                middle + shift + (out * cos(a) + front * sin(a)) * far for a in turns
            ]
            if thumb:
                curl = [2 * middle + 2 * shift - p for p in curl]
                curl = [p + axis * -0.095 for p in curl]
            clay.tube(
                fore,
                [tuple(p) for p in curl],
                [0.034, 0.033, 0.03, 0.025][: len(curl)],
                hide,
                "hide",
                soft=0.012,
            )
            tip = (curl[-1] - curl[-2]).normalized()
            outward = (curl[-1] - middle - shift).normalized()
            nails.ball(
                "bone",
                0.017,
                tuple(curl[-1] + tip * 0.012 + outward * 0.012),
                nail,
                sides=8,
            )
        rig.detail(fore, nails)

        thigh, shin, foot = f"thigh_{name}", f"shin_{name}", f"foot_{name}"
        rig.joint(thigh, "hips", (side * 0.23, 0.05, 0.94))
        rig.joint(shin, thigh, (side * 0.3, -0.04, 0.53))
        rig.joint(foot, shin, (side * 0.31, 0.06, 0.15))
        clay.tube(
            thigh,
            [(side * 0.24, 0.05, 0.92), (side * 0.3, -0.04, 0.53)],
            [0.205, 0.145],
            hide,
            "hide",
            soft=0.07,
        )
        clay.ball(
            shin,
            (0.1, 0.075, 0.095),
            (side * 0.3, -0.12, 0.53),
            dark,
            "hide",
            soft=0.05,
        )
        clay.tube(
            shin,
            [
                (side * 0.3, -0.04, 0.52),
                (side * 0.315, 0.03, 0.36),
                (side * 0.31, 0.06, 0.16),
            ],
            [0.14, 0.142, 0.1],
            hide,
            "hide",
            soft=0.05,
        )
        clay.ball(
            foot,
            (0.135, 0.21, 0.095),
            (side * 0.325, -0.03, 0.1),
            hide,
            "hide",
            (0, 0, side * 0.15),
            0.05,
        )
        toes = Shape(9)
        for toe in range(4):
            x = side * (0.235 + toe * 0.067)
            y = -0.2 - 0.028 * sin(pi * (toe + 0.6) / 3.6)
            clay.ball(
                foot, (0.041, 0.075, 0.05), (x, y, 0.052), hide, "hide", soft=0.022
            )
            toes.ball(
                "bone", (0.027, 0.036, 0.021), (x, y - 0.058, 0.066), nail, sides=8
            )
        rig.detail(foot, toes)

        rig.hurt(
            arm, [(side * 0.58, 0.08, 1.98), (side * 0.77, 0.08, 1.52)], 0.185, "arm"
        )
        rig.hurt(
            fore, [(side * 0.79, 0.07, 1.42), (side * 0.8, -0.18, 1.04)], 0.155, "arm"
        )
        rig.hurt(fore, [(side * 0.81, -0.27, 0.9)], 0.135, "arm")
        rig.hurt(
            thigh, [(side * 0.25, 0.04, 0.86), (side * 0.3, -0.04, 0.55)], 0.185, "leg"
        )
        rig.hurt(
            shin, [(side * 0.3, -0.03, 0.5), (side * 0.31, 0.05, 0.18)], 0.155, "leg"
        )
        rig.hurt(foot, [(side * 0.325, -0.08, 0.1)], (0.155, 0.225, 0.11), "leg")

    face = rig.clay(0.0085, share=0.5, bend=0.03, spread=0.012)
    face.ball("head", (0.16, 0.185, 0.18), (0, -0.33, 2.32), hide, "hide", soft=0.05)
    face.tube(
        "head",
        [(0, -0.12, 2.15), (0, -0.3, 2.26)],
        [0.15, 0.13],
        hide,
        "hide",
        soft=0.05,
    )
    face.ball("head", (0.12, 0.09, 0.07), (0, -0.45, 2.25), hide, "hide", soft=0.05)
    face.ball("head", (0.04, 0.055, 0.042), (0, -0.53, 2.305), pale, "hide", soft=0.025)
    face.tube(
        "head",
        [(0, -0.49, 2.37), (0, -0.53, 2.32)],
        [0.028, 0.03],
        hide,
        "hide",
        soft=0.03,
    )
    face.tube(
        "jaw",
        [
            (0.125, -0.32, 2.23),
            (0.105, -0.43, 2.17),
            (0, -0.5, 2.155),
            (-0.105, -0.43, 2.17),
            (-0.125, -0.32, 2.23),
        ],
        [0.05, 0.052, 0.058, 0.052, 0.05],
        hide,
        "hide",
        soft=0.025,
    )
    face.ball("jaw", (0.1, 0.1, 0.035), (0, -0.4, 2.16), dark, "hide", soft=0.04)
    for _, side in SIDES:
        face.tube(
            "head",
            [
                (side * 0.015, -0.505, 2.383),
                (side * 0.075, -0.495, 2.4),
                (side * 0.135, -0.42, 2.375),
            ],
            [0.024, 0.029, 0.022],
            dark,
            "hide",
            soft=0.025,
        )
        face.ball(
            "head",
            0.039,
            (side * 0.068, -0.499, 2.352),
            dark,
            "hide",
            soft=0.015,
            cut=True,
        )
        face.ball(
            "head",
            (0.024, 0.02, 0.018),
            (side * 0.036, -0.525, 2.29),
            hide,
            "hide",
            soft=0.012,
        )
        face.ball(
            "head",
            (0.05, 0.022, 0.034),
            (side * 0.178, -0.3, 2.33),
            pale,
            "hide",
            (0, side * -0.5, side * 0.4),
            0.02,
        )
    bits = Shape(2)
    lids = Shape(3)
    for _, side in SIDES:
        at = (side * 0.068, -0.497, 2.352)
        bits.ball("eye", 0.032, at, (1.0, 0.70, 0.28), sides=16)
        lids.ball("skin", 0.035, at, dark, sides=14)
        bits.ball("dark", (0.009, 0.006, 0.008), (side * 0.021, -0.578, 2.293), sides=8)
        bits.tube(
            "bone",
            [(side * 0.02, -0.515, 2.236), (side * 0.021, -0.522, 2.205)],
            [0.0125, 0.007],
            7,
            nail,
        )
    rig.joint("lids", "head", (0, -0.493, 2.352))
    rig.detail("head", bits)
    rig.detail("lids", lids)
    tusks = Shape(4)
    for _, side in SIDES:
        tusks.tube(
            "bone",
            [
                (side * 0.066, -0.49, 2.18),
                (side * 0.079, -0.522, 2.23),
                (side * 0.077, -0.527, 2.275),
                (side * 0.069, -0.518, 2.305),
            ],
            [0.021, 0.0185, 0.0125, 0.002],
            9,
            (1, 0.9, 0.68),
        )
        tusks.tube(
            "bone",
            [(side * 0.03, -0.52, 2.19), (side * 0.031, -0.53, 2.226)],
            [0.0125, 0.006],
            7,
            nail,
        )
    rig.detail("jaw", tusks)

    torso = Clay(clay.voxel, bend=clay.bend)
    torso.pieces = [
        piece for piece in clay.pieces if piece.joint in ("hips", "belly", "chest")
    ]

    def follow(point: Vector) -> Weights:
        names, shares = torso.weights(np.array([point], np.float32))
        return {name: float(s) for name, s in zip(names, shares[0]) if s > 0}

    irons = Shape(5)
    lean = 0.42
    for side in (1, -1):
        spots, outs = around(torso, (0, 0, 1.68), (side * lean, 0, 0.9), 46)
        chain(irons, spots, outs, IRON)
    rig.detail("chest", irons, weigh=follow)

    belt = Shape(6)
    spots, outs = around(torso, (0, 0, 1.0), (1, 0, 0.0), 36)
    belt.tube(
        "wood",
        [tuple(Vector(p) + Vector(n) * 0.012) for p, n in zip(spots, outs)],
        [(0.014, 0.06)] * len(spots),
        8,
        (0.6, 0.42, 0.3),
    )
    buckle = min(spots, key=lambda p: p[1])
    belt.block(
        "iron", (0.2, 0.04, 0.16), (0, buckle[1] - 0.03, 1.0), tint=IRON, bevel=0.02
    )
    belt.block("gold", (0.11, 0.03, 0.08), (0, buckle[1] - 0.05, 1.0), bevel=0.012)
    rig.detail("hips", belt)

    skirt = Shape(7)
    rows = []
    for row in range(8):
        down = row / 7
        ring = []
        for step in range(49):
            a = tau * step / 48
            fold = 0.02 * down * sin(9 * a) + 0.012 * down * sin(23 * a + 1)
            hem = 0.05 * (sin(17 * a) + sin(29 * a)) if row == 7 else 0
            wide, deep = 0.47 + 0.08 * down + fold, 0.37 + 0.06 * down + fold
            at = (wide * sin(a), 0.04 + deep * cos(a), 0.99 - 0.42 * down + hem)
            ring.append(at)
        rows.append(ring)
    skirt.cloth("cloth", rows[::-1], leather, 0.008)

    def hang(point: Vector) -> Weights:
        down = min(max((0.95 - point.z) / 0.4, 0), 1) * 0.75
        left = ease(0.5 + point.x / 0.3)
        return {
            "hips": 1 - down,
            "thigh_left": down * left + 1e-4,
            "thigh_right": down * (1 - left) + 1e-4,
        }

    rig.detail("hips", skirt, weigh=hang)

    rig.joint("keys", "hips", (0.36, -0.32, 0.96))
    bunch = Shape(10)
    loop = [
        (0.36 + 0.075 * sin(tau * s / 16), -0.34, 0.9 + 0.075 * cos(tau * s / 16))
        for s in range(17)
    ]
    bunch.tube("steel", loop, 0.008, 6)
    for index in range(5):
        a = (index - 2) * 0.42
        root = Vector((0.36 + 0.075 * sin(a), -0.345 - 0.012 * (index % 2), 0.83))
        way = Vector((sin(a), 0, -cos(a)))
        ring = [
            root
            + way * 0.02
            + (way * cos(tau * s / 8) + way.cross((0, 1, 0)) * sin(tau * s / 8)) * 0.024
            for s in range(9)
        ]
        skin = "gold" if index == 2 else "iron"
        bunch.tube(skin, ring, 0.007, 6, IRON)
        tip = root + way * 0.17
        bunch.tube(skin, [root + way * 0.044, tip], 0.0085, 6, IRON)
        flat = way.cross((0, 1, 0))
        for back in (0.0, 0.032):
            bunch.tube(
                skin,
                [tip - way * back, tip - way * back + flat * 0.034],
                0.0075,
                5,
                IRON,
            )
    rig.detail("keys", bunch)

    guard = Shape(11)
    for index in range(4):
        faces = guard.lathe(
            "iron",
            [
                (0.29 - index * 0.022, -0.1),
                (0.3 - index * 0.022, -0.085),
                (0.27 - index * 0.02, 0.0),
                (0.17, 0.1),
                (0.05, 0.135),
            ],
            22,
            tint=IRON,
        )
        guard.move(
            faces,
            place(
                (0.6 + index * 0.05, 0.08, 2.09 - index * 0.105),
                (0, 0.5 + index * 0.16, 0),
                (0.86, 0.95, 1),
            ),
        )
    for index in range(9):
        a = tau * index / 9
        at = place((0.6, 0.08, 2.09), (0, 0.5, 0), (0.86, 0.95, 1)) @ Vector(
            (0.29 * cos(a), 0.29 * sin(a), -0.06)
        )
        guard.ball("iron", 0.02, tuple(at), (1, 0.97, 0.94), sides=8)
    rig.detail("arm_left", guard)
    cuff = Shape(12)
    turn = (
        Matrix.Translation((-0.803, -0.115, 1.125))
        @ Euler((-0.6, 0, 0)).to_matrix().to_4x4()
    )
    for low in (-0.1, 0.0, 0.1):
        wide = 0.142 + low * 0.24
        faces = cuff.lathe(
            "iron",
            [
                (wide, low - 0.045),
                (wide + 0.014, low - 0.036),
                (wide + 0.022, low + 0.036),
                (wide + 0.01, low + 0.045),
            ],
            18,
            tint=IRON,
        )
        cuff.move(faces, turn)
    rig.detail("forearm_right", cuff)

    # The cage stands on a collar, and three locks hold it shut.
    rig.joint("cage", "head", (0, -0.33, 2.3))
    cage = Shape(13)
    wide, deep = 0.235, 0.285
    for z, thick, tall, grow in (
        (-0.24, 0.016, 0.03, 1.04),
        (-0.07, 0.01, 0.018, 1.0),
        (0.13, 0.013, 0.028, 0.98),
    ):
        ring = [
            (wide * grow * sin(tau * s / 32), deep * grow * cos(tau * s / 32), z)
            for s in range(33)
        ]
        cage.tube("iron", ring, [(thick, tall)] * 33, 8, IRON)
    for index in range(12):
        a = tau * index / 12
        x, y = wide * sin(a), -deep * cos(a)
        bar = [
            (x * 1.03, y * 1.03, -0.24),
            (x, y, -0.07),
            (x * 0.98, y * 0.98, 0.13),
            (x * 0.72, y * 0.72, 0.21),
            (x * 0.2, y * 0.2, 0.25),
        ]
        cage.tube("iron", bar, 0.0105, 7, (0.82, 0.78, 0.74))
        cage.ball("iron", 0.016, (x * 1.03, y * 1.03, 0.13), (1, 0.97, 0.94), sides=8)
    cage.lathe(
        "iron",
        [(0.085, 0.235), (0.08, 0.255), (0.04, 0.272), (0.018, 0.28), (0.02, 0.31)],
        14,
        tint=IRON,
    )
    rig.detail("cage", cage, "cage")
    rig.hurt_box("cage", (0.5, 0.6, 0.55), (0, 0, 0.01), "cage", frame="cage")

    # Where the chains cross, on a shoulder, and on the other hip.
    spots, outs = around(torso, (0, 0, 1.68), (-lean, 0, 0.9), 96)
    other, wards = around(torso, (0, 0, 1.68), (lean, 0, 0.9), 96)
    front = [i for i, p in enumerate(spots) if p[1] < -0.1]
    cross = min(front, key=lambda i: abs(spots[i][0]))
    places = [
        ("chest", spots[cross], outs[cross]),
        ("chest", *_near(other, wards, 1.93)),
        ("belly", *_near(other, wards, 1.24)),
    ]
    for index, (joint, spot, out) in enumerate(places):
        out = Vector(out)
        flat = Vector((out.x, out.y, 0)).normalized()
        at = Vector(spot) + out * 0.045 + flat * 0.02
        turn = (0, 0, pi / 2 + np.arctan2(flat.y, flat.x))
        name = rig.joint(f"lock_{index}", joint, tuple(at), turn)
        lock = Shape(20 + index)
        padlock(lock)
        rig.detail(name, lock, name)
        rig.hurt(name, [(0, 0, -0.03)], (0.115, 0.07, 0.125), name, name)

    rig.joint("key", "forearm_right", grips["right"][0], (-0.7, 0, 0))
    mace = Shape(14)
    giant_key(mace)
    rig.detail("key", mace, "key")
    rig.hurt("key", [(0, 0, 0.42), (0, 0, -0.7)], 0.065, "key", "key")
    rig.hurt_box("key", (0.68, 0.1, 0.4), (0, 0, -0.93), "key", frame="key")

    rig.joint("lantern", "forearm_left", grips["left"][0])
    rig.joint("glow", "lantern", (0, 0, -0.35), local=True)
    lamp, fire = Shape(15), Shape(16)
    lantern(lamp, fire)
    rig.detail("lantern", lamp, "lantern")
    rig.detail("glow", fire, "lantern")
    rig.hurt("lantern", [(0, 0, -0.26), (0, 0, -0.42)], 0.16, "lantern", "lantern")

    rig.hurt("chest", [(-0.22, 0.08, 1.95), (0.22, 0.08, 1.95)], 0.37, "body")
    rig.hurt("belly", [(0, -0.05, 1.3)], (0.475, 0.435, 0.43), "body")
    rig.hurt("hips", [(-0.12, 0.05, 0.92), (0.12, 0.05, 0.92)], 0.29, "body")
    rig.hurt("head", [(0, -0.33, 2.31)], (0.19, 0.205, 0.205), "head")
    rig.hurt("jaw", [(0, -0.4, 2.18)], (0.15, 0.15, 0.075), "head")

    def chain_of(pose: Pose, joints: Sequence[str]) -> Matrix:
        turned = Matrix.Identity(3)
        for joint in joints:
            spin = (*pose.get(joint, ()), None, None)[1]
            turned = turned @ Euler(spin or (0, 0, 0)).to_matrix()
        return turned

    def hold(pose: Pose, angle: float, tilt: float = 0.0) -> Pose:
        """Points the key, whatever the arm does. At 0 it points down, and at -pi / 2 forward."""
        arm = chain_of(pose, ("hips", "belly", "chest", "arm_right", "forearm_right"))
        grip = arm @ Euler((-0.7, 0, 0)).to_matrix()
        aim = Euler((0, tilt, 0)).to_matrix() @ Euler((angle, 0, 0)).to_matrix()
        pose["key"] = (None, tuple((grip.inverted() @ aim).to_euler()))
        return pose

    def placed(pose: Pose, joint: str, point: Point) -> Vector:
        """Where a point of the model goes when `joint` carries it."""
        line = [joint]
        while parent := rig.parents[line[-1]]:
            line.append(parent)
        whole = Matrix.Identity(4)
        for name in reversed(line):
            move, spin, scale = (*pose.get(name, ()), None, None, None)[:3]
            rest = rig.rest[name].translation
            move = rest + Vector(move or (0, 0, 0))
            whole = whole @ place(move, spin or (0, 0, 0), scale or (1, 1, 1))
            whole = whole @ Matrix.Translation(-rest)
        return whole @ Vector(point)

    # Round parts that can touch the floor: joint, center, and radius.
    ground: list[tuple[str, Point, float]] = [
        ("belly", (0, -0.05, 1.27), 0.41),
        ("chest", (0, 0.04, 1.84), 0.33),
        ("hips", (0, 0.06, 0.98), 0.25),
    ]
    for name, side in SIDES:
        ground += [
            (f"foot_{name}", (side * 0.33, -0.27, 0.03), 0.03),
            (f"foot_{name}", (side * 0.32, 0.12, 0.03), 0.03),
            (f"shin_{name}", (side * 0.3, -0.06, 0.53), 0.14),
        ]

    def settle(pose: Pose, sway: float = 0.0, flat: bool = True) -> Pose:
        """Puts the body on the floor, and lets the lantern hang down.

        With `flat`, the pose gives the pitch of each foot against the floor. The eyes are open
        unless the pose closes them.
        """
        for name in ("left", "right") if flat else ():
            foot = f"foot_{name}"
            leg = chain_of(pose, ("hips", f"thigh_{name}", f"shin_{name}"))
            pitch = Euler((*pose.get(foot, ()), None, None)[1] or (0, 0, 0)).to_matrix()
            pose[foot] = (None, tuple((leg.inverted() @ pitch).to_euler()))
        move, spin = (*pose.get("hips", ()), None, None)[:2]
        low = min(placed(pose, joint, at).z - size for joint, at, size in ground)
        x, y, z = move or (0, 0, 0)
        pose["hips"] = ((x, y, z - low), spin)
        turned = chain_of(pose, ("hips", "belly", "chest", "arm_left", "forearm_left"))
        level = turned.inverted() @ Euler((sway, sway * 0.6, 0)).to_matrix()
        pose["lantern"] = (None, tuple(level.to_euler()))
        pose.setdefault("lids", (None, None, HIDDEN))
        pose.setdefault("key", (None, (0, 0, 0)))
        pose.setdefault("keys", (None, (sway * 0.8, sway, 0)))
        return pose

    def sleep(t: float) -> Pose:
        """Stands bent over, and snores. It breathes in until 0.45, and out until 0.9."""
        full = ease(t / 0.45) * (1 - ease((t - 0.5) / 0.4))
        pose = settle(
            {
                "hips": ((0, 0.03, 0), None),
                "belly": (None, (0.2 - 0.05 * full, 0, 0), (1 + 0.04 * full,) * 3),
                "chest": (None, (0.2 - 0.07 * full, 0, 0.05)),
                "head": (None, (0.5 - 0.12 * full, 0.12, 0.1)),
                "jaw": (None, (0.2 * full, 0, 0)),
                "lids": (None, None, (1, 1, 1)),
                "arm_left": (None, (-0.38 + 0.08 * full, 0, 0)),
                "arm_right": (None, (-0.42 + 0.08 * full, 0, 0)),
                "forearm_right": (None, (0.12, 0, 0)),
                "thigh_left": (None, (-0.22, 0, 0)),
                "shin_left": (None, (0.42, 0, 0)),
                "thigh_right": (None, (-0.22, 0, 0)),
                "shin_right": (None, (0.42, 0, 0)),
            },
            0.03 * swing(t),
        )
        return hold(pose, -0.98)

    def idle(t: float) -> Pose:
        breath = swing(t)
        pose = settle(
            {
                "belly": (
                    None,
                    (0.02 * breath, 0, 0.03 * swing(t, 0.2)),
                    (1 + 0.018 * breath,) * 3,
                ),
                "chest": (None, (-0.03 * breath, 0, 0.05 * swing(t, 0.15))),
                "head": (
                    None,
                    (0.04 * breath, 0.05 * swing(t, 0.4), 0.2 * swing(t, 0.1)),
                ),
                "jaw": (None, (0.05 + 0.04 * breath, 0, 0)),
                "arm_left": (None, (-0.55 + 0.05 * breath, 0, 0.08)),
                "forearm_left": (None, (-0.5, 0, 0)),
                "arm_right": (None, (-0.08 + 0.04 * breath, 0, 0)),
                "forearm_right": (None, (-0.08, 0, 0)),
            },
            0.06 * swing(t, 0.3),
        )
        return hold(pose, -0.88 + 0.03 * breath)

    def between(a: Pose, b: Pose, share: float) -> Pose:
        """A pose on the way from `a` to `b`."""
        mixed: Pose = {}
        for joint in {**a, **b}:
            first = (*a.get(joint, ()), None, None, None)[:3]
            last = (*b.get(joint, ()), None, None, None)[:3]
            mixed[joint] = tuple(
                tuple(
                    x + (y - x) * share
                    for x, y in zip(first[i] or rest, last[i] or rest)
                )
                for i, rest in enumerate(((0, 0, 0), (0, 0, 0), (1, 1, 1)))
            )
        return mixed

    def wake(t: float) -> Pose:
        """Opens its eyes, straightens up, and roars at the player."""
        up = ease((t - 0.12) / 0.3)
        roar = ease((t - 0.42) / 0.12) * (1 - ease((t - 0.84) / 0.16))
        pose = between(sleep(0), idle(0), up)
        shake = 0.05 * roar * swing(t, 0, 14)
        extra = {
            "belly": (-0.12 * roar, 0, 0),
            "chest": (-0.16 * roar, 0, shake),
            "head": (-0.1 * roar, shake, shake),
            "jaw": (0.55 * roar, 0, 0),
            "arm_left": (0.2 * roar, -0.45 * roar, 0),
            "arm_right": (0.1 * roar, 0.5 * roar, 0),
            "forearm_right": (-0.5 * roar, 0, 0),
        }
        for joint, more in extra.items():
            move, spin, scale = pose[joint]
            pose[joint] = (
                move,
                tuple(a + b for a, b in zip(spin or (0, 0, 0), more)),
                scale,
            )
        pose["lids"] = (None, None, (1, 1, 1) if t < 0.1 else HIDDEN)
        return hold(
            settle(pose, 0.25 * roar * swing(t, 0, 3)), -0.98 + 0.1 * up + 0.35 * roar
        )

    def walk(t: float) -> Pose:
        """The left foot lands at 0.25 of the clip, and the right one at 0.75."""
        pose: Pose = {
            "hips": (
                (0.05 * swing(t), 0, 0),
                (0.05, 0.05 * swing(t), 0.1 * swing(t, 0.25)),
            ),
            "belly": (None, (0.04, -0.05 * swing(t), -0.05 * swing(t, 0.25))),
            "chest": (None, (0.05, -0.05 * swing(t), -0.12 * swing(t, 0.25))),
            "head": (None, (-0.1, 0.03 * swing(t), 0.06 * swing(t, 0.25))),
            "jaw": (None, (0.06, 0, 0)),
            "arm_left": (None, (-0.55 + 0.12 * swing(t, 0.25), 0, 0.08)),
            "forearm_left": (None, (-0.5, 0, 0)),
            "arm_right": (None, (-0.1 - 0.2 * swing(t, 0.25), 0, 0)),
            "forearm_right": (None, (-0.12, 0, 0)),
        }
        for name, phase in (("left", 0.0), ("right", 0.5)):
            # A leg swings forward while its phase is between 0.75 and 1.25.
            stride = -0.38 * swing(t, phase)
            lift = max(swing(t, phase + 0.25), 0)
            pose[f"thigh_{name}"] = (None, (stride - 0.2 * lift, 0, 0))
            pose[f"shin_{name}"] = (None, (0.1 + 0.55 * lift, 0, 0))
            pose[f"foot_{name}"] = (None, (0.35 * lift, 0, 0))
        return hold(settle(pose, 0.16 * swing(t, 0.1, 2)), -1.02 - 0.1 * swing(t, 0.25))

    def slam(t: float) -> Pose:
        """Holds the key up for a second, and brings it down on the floor at 0.8."""
        lift, hit = ease(t / 0.35), ease((t - 0.72) / 0.08)
        back = 1 - ease((t - 0.88) / 0.12)
        up = lift * (1 - hit)
        shake = 0.03 * up * swing(t, 0, 16)
        rest = idle(0)
        pose: Pose = {
            "hips": (
                (0, (0.08 * up - 0.22 * hit) * back, 0),
                None,
            ),
            "belly": (None, ((-0.16 * up + 0.32 * hit) * back, 0, 0)),
            "chest": (
                None,
                (
                    (-0.2 * up + 0.42 * hit) * back,
                    0,
                    (-0.3 * up + 0.38 * hit) * back + shake,
                ),
            ),
            "head": (None, ((0.3 * up - 0.5 * hit) * back, 0, 0.2 * up)),
            "jaw": (None, (0.05 + 0.4 * hit * back, 0, 0)),
            "arm_right": (
                None,
                (
                    -0.08 + (-1.15 * up - 0.62 * hit) * back,
                    -0.2 * up,
                    (0.15 * up + 0.2 * hit) * back,
                ),
            ),
            "forearm_right": (None, (-0.08 + (-1.35 * up - 0.12 * hit) * back, 0, 0)),
            "arm_left": (None, (-0.55 + 0.5 * hit * back, -0.35 * up, 0.08)),
            "forearm_left": rest["forearm_left"],
        }
        crouch = (0.3 * up + 0.42 * hit) * back
        for name, side in SIDES:
            pose[f"thigh_{name}"] = (None, (-crouch - 0.18 * side * hit * back, 0, 0))
            pose[f"shin_{name}"] = (None, (crouch * 1.6, 0, 0))
        # The key swings back under the arm. It comes down across the body, because a key that
        # stands straight up would go through the beams.
        angle = -0.88 + 3.1 * lift if hit == 0 else 2.22 - tau + 3.0 * hit * back
        if hit > 0:
            angle += (1 - back) * (tau - 3.1)
        return hold(
            settle(pose, 0.2 * hit * back * swing(t, 0, 5)),
            angle,
            -max(1.35 * up, 1.5 * min(4 * hit * (1 - hit), 1)),
        )

    def sweep(t: float) -> Pose:
        """Turns away with the key behind its back, and swings it across at 0.78."""
        wind, cut = ease(t / 0.4), ease((t - 0.7) / 0.16)
        back = 1 - ease((t - 0.88) / 0.12)
        turn = (-0.5 * wind + 1.15 * cut) * back
        crouch = 0.25 * wind * back
        pose: Pose = {
            "hips": (None, (0, 0, 0.3 * turn)),
            "belly": (None, (0.06 * wind * back, 0, 0.35 * turn)),
            "chest": (None, (0.1 * wind * back, 0, 0.75 * turn)),
            "head": (None, (-0.1 * wind * back, 0, -1.0 * turn)),
            "jaw": (None, (0.05 + 0.4 * cut * back, 0, 0)),
            "arm_right": (
                None,
                (-0.08 + (0.35 * wind - 1.25 * cut) * back, 0.55 * wind * back, 0),
            ),
            "forearm_right": (None, (-0.08 - 0.3 * wind * back, 0, 0)),
            "arm_left": (None, (-0.55 + 0.35 * cut * back, -0.4 * wind * back, 0.08)),
            "forearm_left": (None, (-0.5, 0, 0)),
        }
        for name in ("left", "right"):
            pose[f"thigh_{name}"] = (None, (-crouch, 0, -0.1 * turn))
            pose[f"shin_{name}"] = (None, (crouch * 1.7, 0, 0))
        return settle(pose, 0.3 * cut * back * swing(t, 0, 4))

    def stagger(t: float) -> Pose:
        """Reels back when a lock breaks or the lantern goes out."""
        hit = ease(t / 0.14) * (1 - ease((t - 0.45) / 0.55))
        shake = hit * swing(t, 0, 4)
        pose: Pose = {
            "hips": ((0.05 * shake, 0.2 * hit, 0), (-0.1 * hit, 0, 0.1 * hit)),
            "belly": (None, (-0.2 * hit, 0.05 * shake, 0)),
            "chest": (None, (-0.24 * hit, 0.05 * shake, 0.3 * hit)),
            "head": (None, (-0.25 * hit, 0.14 * shake, 0.25 * shake)),
            "jaw": (None, (0.05 + 0.5 * hit, 0, 0)),
            "arm_left": (None, (-0.55 - 0.35 * hit, -0.5 * hit, 0.08)),
            "forearm_left": (None, (-0.5 - 0.4 * hit, 0, 0)),
            "arm_right": (None, (-0.08 - 0.45 * hit, 0.65 * hit, 0)),
            "forearm_right": (None, (-0.08 - 0.5 * hit, 0, 0)),
            "thigh_left": (None, (-0.12 * hit, 0, 0)),
            "shin_left": (None, (0.45 * hit, 0, 0)),
            "thigh_right": (None, (0.38 * hit, 0, 0)),
            "shin_right": (None, (0.2 * hit, 0, 0)),
        }
        return hold(settle(pose, 0.5 * shake), -0.88 + 0.55 * hit)

    def die(t: float) -> Pose:
        """Falls to its knees at 0.35, and onto its belly at 0.75."""
        knees, fall = drop(t, 0.08, 0.35), drop(t, 0.45, 0.75)
        bounce = 0.05 * sin(pi * min(max((t - 0.75) / 0.12, 0), 1))
        sway = (1 - fall) * knees * 0.06 * swing(t, 0, 5)
        pose: Pose = {
            "hips": (
                (0, 0.1 * knees + 0.35 * fall, 0),
                (0.12 * knees + 1.28 * fall, sway, 0),
            ),
            "belly": (None, (0.08 * knees - 0.02 * fall, sway, 0)),
            "chest": (None, (0.15 * knees - 0.12 * fall, sway, 0)),
            "head": (None, (0.35 * knees - 0.95 * fall, 0.1 * fall, 0.3 * fall)),
            "jaw": (None, (0.05 + 0.25 * knees, 0, 0)),
            "lids": (None, None, (1, 1, 1) if t > 0.6 else HIDDEN),
        }
        # Both arms turn against the body, so that the hands end up on the floor in front of it.
        body = chain_of(pose, ("hips", "belly", "chest"))
        for name, side, start in (("left", 1, -0.55), ("right", -1, -0.08)):
            way = start + (-0.45 - start) * knees - 0.8 * fall
            turn = Euler((way, 0, side * 0.25 * fall)).to_matrix()
            pose[f"arm_{name}"] = (None, tuple((body.inverted() @ turn).to_euler()))
            bend = -0.5 * (1 - knees) if name == "left" else -0.08
            pose[f"forearm_{name}"] = (None, (bend + 0.3 * fall, 0, 0))
            pose[f"thigh_{name}"] = (None, (-0.3 * knees + 0.2 * fall, 0, 0))
            pose[f"shin_{name}"] = (None, (1.7 * knees - 1.45 * fall, 0, 0))
            pose[f"foot_{name}"] = (None, (0.75 * knees + 0.3 * fall, 0, 0))
        swinging = 0.3 * knees * (1 - fall) * swing(t, 0, 4)
        pose = settle(pose, swinging - 1.5 * fall, flat=False)
        move, spin = pose["hips"]
        x, y, z = move or (0, 0, 0)
        pose["hips"] = ((x, y, z + bounce), spin)
        hand = placed(pose, "forearm_right", grips["right"][0]).z
        lying = -acos(min(max((hand - 0.06) / 1.1, 0), 1))
        return hold(pose, (-0.88 - 0.6 * knees) * (1 - fall) + lying * fall)

    rig.clip("idle", 3.0, idle)
    rig.clip("sleep", 4.0, sleep)
    rig.clip("wake", 2.4, wake)
    rig.clip("walk", 1.5, walk)
    rig.clip("slam", 2.1, slam)
    rig.clip("sweep", 2.0, sweep)
    rig.clip("stagger", 1.3, stagger)
    rig.clip("die", 2.4, die)
    rig.finish(24000, 2048)


def _near(spots: Array, outs: Array, up: float) -> tuple[Array, Array]:
    """The place on the front of a loop that is `up` meters high."""
    front = [i for i, p in enumerate(spots) if p[1] < 0]
    best = min(front, key=lambda i: abs(spots[i][2] - up))
    return spots[best], outs[best]
