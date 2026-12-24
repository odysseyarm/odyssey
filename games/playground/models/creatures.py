"""All creatures except the jailer. They face the player, which is -Y here."""

from collections.abc import Callable
from math import cos, pi, sin, tau

from mathutils import Vector

from flesh import Clay
from kinds import Point, Pose, Weights
from shapes import Rig, Shape, place

# The joints of a leg, its side, and which pair it is in.
type Leg = tuple[str, str, int, int]

SIDES = (("left", 1), ("right", -1))


def ease(t: float) -> float:
    t = min(max(t, 0), 1)
    return t * t * (3 - 2 * t)


def swing(t: float, phase: float = 0, times: float = 1) -> float:
    return sin(tau * (t * times + phase))


def drop(t: float, start: float = 0.0, end: float = 1.0) -> float:
    """Falls from 0 to 1 between two moments, and speeds up on the way."""
    return min(max((t - start) / (end - start), 0), 1) ** 2


def rat() -> None:
    """0.6 m from nose to rump, and nearly as much again of tail."""
    rig = Rig("rat")
    fur, dark, pale = (0.74, 0.55, 0.38), (0.55, 0.39, 0.27), (0.90, 0.80, 0.68)
    pink = (0.94, 0.60, 0.55)
    rig.joint("body", None, (0, 0.13, 0.15))
    rig.joint("chest", "body", (0, 0.0, 0.16))
    rig.joint("head", "chest", (0, -0.18, 0.175))
    rig.joint("jaw", "head", (0, -0.225, 0.15))
    clay = rig.clay(0.0046, tufts=900)
    back = [
        (0, 0.225, 0.115),
        (0, 0.17, 0.155),
        (0, 0.08, 0.178),
        (0, -0.02, 0.17),
        (0, -0.11, 0.155),
        (0, -0.19, 0.172),
    ]
    clay.tube(
        ["body", "body", "body", "chest", "chest"],
        back,
        [0.055, 0.092, 0.1, 0.09, 0.076, 0.058],
        [fur, dark, dark, dark, fur, fur],
        soft=0.05,
    )
    clay.ball("body", (0.092, 0.115, 0.075), (0, 0.1, 0.11), fur, soft=0.05)
    clay.ball("body", (0.075, 0.13, 0.05), (0, 0.05, 0.075), pale, soft=0.05)
    clay.ball("chest", (0.062, 0.09, 0.05), (0, -0.08, 0.095), pale, soft=0.05)
    skull = [(0, -0.2, 0.178), (0, -0.25, 0.18), (0, -0.3, 0.166), (0, -0.348, 0.154)]
    clay.tube(
        "head", skull, [0.055, 0.05, 0.036, 0.021], [fur, fur, fur, pale], soft=0.03
    )
    clay.ball(
        "head", (0.01, 0.012, 0.009), (0, -0.369, 0.158), pink, "skin", soft=0.006
    )
    clay.tube(
        "jaw", [(0, -0.23, 0.145), (0, -0.318, 0.134)], [0.03, 0.012], pale, soft=0.012
    )
    for name, side in SIDES:
        clay.ball(
            "head", (0.027, 0.036, 0.028), (side * 0.028, -0.25, 0.156), fur, soft=0.03
        )
        clay.ball(
            "head",
            (0.015, 0.02, 0.013),
            (side * 0.0125, -0.342, 0.146),
            pale,
            soft=0.012,
        )
        clay.ball(
            "head",
            (0.014, 0.024, 0.012),
            (side * 0.032, -0.272, 0.202),
            dark,
            soft=0.02,
        )
        clay.ball(
            "head",
            0.0145,
            (side * 0.044, -0.282, 0.186),
            dark,
            "skin",
            soft=0.008,
            cut=True,
        )

        rig.joint(
            f"ear_{name}",
            "head",
            (side * 0.04, -0.215, 0.212),
            (-0.35, side * 0.55, side * 0.45),
        )
        ear = rig.clay(0.0026, f"ear_{name}", share=0.5, spread=0.004)
        ear.ball(
            f"ear_{name}",
            (0.034, 0.013, 0.042),
            (0, 0, 0.032),
            dark,
            "skin",
            soft=0.004,
        )
        ear.ball(
            f"ear_{name}",
            (0.03, 0.015, 0.037),
            (0, -0.0095, 0.036),
            pink,
            "skin",
            soft=0.004,
            cut=True,
        )

        rig.joint(f"leg_fore_{name}", "chest", (side * 0.05, -0.085, 0.125))
        rig.joint(f"paw_fore_{name}", f"leg_fore_{name}", (side * 0.07, -0.07, 0.07))
        clay.ball(
            f"leg_fore_{name}",
            (0.034, 0.05, 0.055),
            (side * 0.054, -0.09, 0.115),
            fur,
            turn=(0.4, 0, 0),
            soft=0.035,
        )
        clay.tube(
            f"paw_fore_{name}",
            [(side * 0.068, -0.07, 0.075), (side * 0.066, -0.115, 0.026)],
            [0.023, 0.0115],
            fur,
            soft=0.02,
        )
        clay.tube(
            f"paw_fore_{name}",
            [(side * 0.066, -0.115, 0.018), (side * 0.067, -0.142, 0.012)],
            [0.0115, 0.0105],
            pink,
            "skin",
            soft=0.01,
        )

        rig.joint(f"leg_hind_{name}", "body", (side * 0.06, 0.15, 0.13))
        rig.joint(f"shin_hind_{name}", f"leg_hind_{name}", (side * 0.095, 0.065, 0.075))
        rig.joint(f"paw_hind_{name}", f"shin_hind_{name}", (side * 0.093, 0.165, 0.03))
        clay.ball(
            f"leg_hind_{name}",
            (0.042, 0.088, 0.07),
            (side * 0.072, 0.115, 0.108),
            fur,
            turn=(0.45, 0, 0),
            soft=0.035,
        )
        clay.tube(
            f"shin_hind_{name}",
            [(side * 0.09, 0.075, 0.066), (side * 0.092, 0.16, 0.034)],
            [0.03, 0.0135],
            fur,
            soft=0.025,
        )
        clay.tube(
            f"paw_hind_{name}",
            [(side * 0.093, 0.165, 0.018), (side * 0.098, 0.068, 0.0125)],
            [0.012, 0.0125],
            pink,
            "skin",
            soft=0.012,
        )
        claws = {
            f"paw_fore_{name}": (0.067, -0.142, 4, 0.024),
            f"paw_hind_{name}": (0.098, 0.07, 5, 0.031),
        }
        for paw, (x, y, toes, long) in claws.items():
            claw = Shape(6)
            for toe in range(toes):
                fan = (toe - (toes - 1) / 2) / (toes - 1)
                root = (side * x + fan * 0.018, y, 0.011)
                tip = (side * x + fan * 0.034, y - long * (1 - 0.5 * abs(fan)), 0.0068)
                clay.tube(paw, [root, tip], [0.0068, 0.0052], pink, "skin", soft=0.004)
                claw.tube(
                    "bone",
                    [
                        tip,
                        (tip[0], tip[1] - 0.009, 0.007),
                        (tip[0], tip[1] - 0.014, 0.001),
                    ],
                    [0.0034, 0.0024, 0.0004],
                    5,
                )
            rig.detail(paw, claw)

    joints: list[str] = []
    spots: list[Point] = [(0, 0.2, 0.1)]
    for index in range(9):
        far = index / 8
        spots.append(
            (
                0.05 * sin(far * 5),
                0.27 + index * 0.057,
                max(0.1 - 0.05 * index, 0.018 - 0.0014 * index) + 0.022 * far * far,
            )
        )
    for index in range(8):
        rig.joint(
            f"tail_{index}",
            f"tail_{index - 1}" if index else "body",
            spots[index + 1] if index else (0, 0.225, 0.1),
        )
        joints.append(f"tail_{index}")
    tail = rig.clay(0.0034, share=0.5)
    tail.tube(
        ["tail_0", *joints],
        spots,
        [0.021 - 0.0017 * i for i in range(10)],
        (0.80, 0.56, 0.50),
        "scale",
        soft=0.006,
    )

    face = Shape(2)
    for _, side in SIDES:
        face.ball(
            "eye", 0.0128, (side * 0.041, -0.2805, 0.187), (0.62, 0.20, 0.18), sides=16
        )
        face.ball(
            "dark", (0.0035, 0.004, 0.003), (side * 0.0055, -0.377, 0.1575), sides=8
        )
        for index in range(6):
            up, fan = (index % 3 - 1), index // 3
            root = (side * 0.021, -0.35 + fan * 0.01, 0.148 + up * 0.005)
            bend = (side * 0.08, -0.36 + fan * 0.025, 0.148 + up * 0.022)
            tip = (side * 0.15, -0.335 + fan * 0.045, 0.138 + up * 0.044)
            face.tube(
                "plain",
                [root, bend, tip],
                [0.0008, 0.0006, 0.0002],
                3,
                (0.8, 0.76, 0.7),
            )
    for x in (-0.0052, 0.0052):
        face.block(
            "bone",
            (0.0088, 0.006, 0.024),
            (x, -0.349, 0.13),
            (0.2, 0, 0),
            (1, 0.86, 0.55),
            0.002,
        )
    rig.detail("head", face)

    rig.hurt("body", [(0, 0.15, 0.135), (0, 0.06, 0.145)], 0.116)
    rig.hurt("chest", [(0, 0.03, 0.14), (0, -0.13, 0.14)], 0.098, "body")
    rig.hurt("head", [(0, -0.21, 0.178), (0, -0.25, 0.175)], 0.068)
    rig.hurt("head", [(0, -0.28, 0.163), (0, -0.35, 0.15)], 0.038)
    for index in range(8):
        rig.hurt(
            f"tail_{index}",
            spots[index + 1 : index + 3],
            0.029 - 0.0012 * index,
            "tail",
        )
    for name, side in SIDES:
        rig.hurt(
            f"ear_{name}", [(0, 0, 0.032)], (0.042, 0.022, 0.05), "head", f"ear_{name}"
        )
        rig.hurt(
            f"paw_fore_{name}",
            [(side * 0.066, -0.08, 0.06), (side * 0.067, -0.135, 0.022)],
            0.031,
            "leg",
        )
        rig.hurt(
            f"shin_hind_{name}",
            [(side * 0.09, 0.08, 0.055), (side * 0.092, 0.155, 0.03)],
            0.04,
            "leg",
        )
        rig.hurt(
            f"paw_hind_{name}",
            [(side * 0.093, 0.15, 0.02), (side * 0.098, 0.05, 0.02)],
            0.029,
            "leg",
        )

    def wag(t: float, wide: float) -> Pose:
        return {
            joint: (None, (0, 0, wide * swing(t, -i * 0.11)))
            for i, joint in enumerate(joints)
        }

    def run(t: float) -> Pose:
        """A bound: the back opens while the fore paws reach, and closes under the hind paws."""
        pose = wag(t, 0.13)
        bend = swing(t)
        pose["body"] = (
            (0, 0.01 * bend, 0.03 + 0.022 * swing(t, 0.2)),
            (0.16 * bend, 0, 0),
        )
        pose["chest"] = (None, (-0.26 * bend, 0, 0))
        pose["head"] = (None, (0.12 * bend, 0, 0))
        pose["tail_0"] = (None, (-0.35 + 0.2 * bend, 0, 0.1 * swing(t)))
        for name, lag in (("left", 0.0), ("right", 0.08)):
            pose[f"ear_{name}"] = (None, (0.25, 0, 0))
            pose[f"leg_fore_{name}"] = (None, (-0.85 * swing(t, 0.03 + lag), 0, 0))
            pose[f"paw_fore_{name}"] = (
                None,
                (0.75 * max(swing(t, 0.72 + lag), 0), 0, 0),
            )
            pose[f"leg_hind_{name}"] = (None, (0.75 * swing(t, lag), 0, 0))
            pose[f"shin_hind_{name}"] = (
                None,
                (-0.6 * max(swing(t, 0.3 + lag), 0), 0, 0),
            )
            pose[f"paw_hind_{name}"] = (
                None,
                (0.7 * max(swing(t, 0.05 + lag), 0), 0, 0),
            )
        return pose

    def idle(t: float) -> Pose:
        """Lifts its nose, sniffs, and looks from side to side."""
        pose = wag(t, 0.07)
        look, up = swing(t, 0.3), ease(swing(t, 0) * 1.6)
        sniff = up * swing(t, 0, 12)
        pose["body"] = (
            None,
            (0.03 * up, 0, 0),
            (1 + 0.012 * swing(t, 0, 4), 1, 1 + 0.012 * swing(t, 0, 4)),
        )
        pose["chest"] = (None, (-0.12 * up, 0, 0.1 * look))
        pose["head"] = (None, (-0.22 * up + 0.05 * sniff, 0.06 * look, 0.3 * look))
        pose["jaw"] = (None, (0.05 * (1 + sniff), 0, 0))
        for name, side in SIDES:
            pose[f"ear_{name}"] = (
                None,
                (0, 0, side * 0.35 * max(swing(t, 0.3 * (side > 0), 2), 0)),
            )
            pose[f"leg_fore_{name}"] = (None, (0.09 * up, 0, 0))
        return pose

    def die(t: float) -> Pose:
        """Rolls onto its side and goes limp."""
        over, limp = ease(t / 0.5), ease((t - 0.35) / 0.65)
        kick = (1 - limp) * over * swing(t, 0, 5)
        pose: Pose = {joint: (None, (-0.12 * limp, 0, 0)) for joint in joints}
        hop = 0.13 * sin(pi * min(t / 0.5, 1))
        pose["body"] = ((-0.04 * over, 0, hop - 0.045 * over), (0, 1.5 * over, 0))
        pose["chest"] = (None, (0.14 * limp, 0, 0.1 * limp))
        pose["head"] = (None, (0.2 * limp, 0, -0.2 * limp))
        pose["jaw"] = (None, (0.4 * limp, 0, 0))
        for name, side in SIDES:
            pose[f"leg_fore_{name}"] = (None, (-0.5 * over + 0.4 * kick * side, 0, 0))
            pose[f"paw_fore_{name}"] = (None, (0.7 * limp, 0, 0))
            pose[f"leg_hind_{name}"] = (None, (0.5 * over + 0.4 * kick * side, 0, 0))
            pose[f"paw_hind_{name}"] = (None, (0.6 * limp, 0, 0))
        return pose

    rig.clip("idle", 3.0, idle)
    rig.clip("run", 0.42, run)
    rig.clip("die", 0.9, die)
    rig.finish(6500)


def legs(
    rig: Rig,
    count: int,
    spread: Callable[[int], tuple[float, float]],
    height: tuple[float, float],
    knee: Callable[[int], Point],
) -> list[Leg]:
    """Pairs of legs with knees. Each one points along +X of its own joint."""
    made = []
    for index in range(count):
        for name, side in SIDES:
            y, angle = spread(index)
            leg, shin = f"leg_{index}_{name}", f"shin_{index}_{name}"
            turn = (0, 0, angle if side > 0 else pi - angle)
            rig.joint(leg, "body", (side * height[0], y, height[1]), turn)
            rig.joint(shin, leg, knee(index), local=True)
            made.append((leg, shin, side, index))
    return made


def gait(made: list[Leg], t: float, lift: float, sweep: float) -> Pose:
    """Alternating tripods. A leg in the air swings forward, and one on the ground swings back."""
    pose: Pose = {}
    for leg, shin, side, index in made:
        phase = 0.5 * ((index + (side > 0)) % 2)
        up = max(swing(t, phase), 0)
        pose[leg] = (None, (0, -lift * up, side * sweep * swing(t, phase + 0.25)))
        pose[shin] = (None, (0, 0.5 * lift * up, 0))
    return pose


def roach() -> None:
    """A cockroach, 0.5 m long, so that it is large enough to hit from across the room."""
    rig = Rig("roach")
    shell, dark, pale = (0.50, 0.23, 0.10), (0.21, 0.10, 0.06), (0.80, 0.56, 0.30)
    rig.joint("body", None, (0, 0.02, 0.075))
    body = rig.clay(0.005, share=0.8)
    body.ball("body", (0.088, 0.185, 0.034), (0, 0.04, 0.072), dark, "shell", soft=0.02)
    for index in range(8):
        wide = 0.103 * (1 - (index / 9) ** 3)
        body.ball(
            "body",
            (wide, 0.024, 0.026),
            (0, -0.05 + index * 0.036, 0.066),
            shell,
            "shell",
            soft=0.004,
        )
    for side in (1, -1):
        body.tube(
            "body",
            [
                (side * 0.028, 0.21, 0.066),
                (side * 0.055, 0.262, 0.078),
                (side * 0.066, 0.3, 0.092),
            ],
            [0.011, 0.009, 0.004],
            shell,
            "shell",
            soft=0.006,
        )
    plate = rig.clay(0.0045, share=0.9, spread=0.004)
    plate.ball(
        "body", (0.101, 0.074, 0.017), (0, -0.122, 0.092), pale, "shell", soft=0.02
    )
    plate.ball(
        "body", (0.078, 0.058, 0.032), (0, -0.12, 0.091), pale, "shell", soft=0.02
    )
    for side in (1, -1):
        plate.ball(
            "body",
            (0.028, 0.04, 0.014),
            (side * 0.032, -0.12, 0.1135),
            dark,
            "shell",
            (0, side * 0.35, side * -0.3),
            0.006,
        )

    rig.joint("head", "body", (0, -0.17, 0.08))
    head = rig.clay(0.0035, share=0.8)
    head.ball(
        "head", (0.044, 0.03, 0.05), (0, -0.188, 0.06), dark, "shell", (-0.35, 0, 0)
    )
    head.ball(
        "head", (0.026, 0.016, 0.02), (0, -0.208, 0.03), shell, "shell", soft=0.01
    )
    for side in (1, -1):
        head.tube(
            "head",
            [(side * 0.014, -0.205, 0.022), (side * 0.004, -0.216, 0.005)],
            [0.009, 0.004],
            dark,
            "shell",
            soft=0.005,
        )
        head.tube(
            "head",
            [
                (side * 0.026, -0.2, 0.026),
                (side * 0.045, -0.232, 0.02),
                (side * 0.036, -0.245, 0.002),
            ],
            [0.006, 0.005, 0.0045],
            pale,
            "shell",
            soft=0.004,
        )
    face = Shape(2)
    for side in (1, -1):
        face.ball(
            "eye",
            (0.014, 0.017, 0.024),
            (side * 0.036, -0.194, 0.071),
            (0.72, 0.80, 0.30),
            sides=16,
        )
    rig.detail("head", face)

    for name, side in SIDES:
        rig.joint(f"feeler_{name}", "head", (side * 0.017, -0.212, 0.082))
        feeler = Shape(3)
        points = [
            (
                side * (0.017 + 0.17 * s),
                -0.212 - 0.34 * s + 0.09 * s * s,
                0.082 + 0.12 * sin(s * 2.7),
            )
            for s in (0, 0.12, 0.25, 0.4, 0.55, 0.7, 0.85, 1)
        ]
        feeler.tube(
            "shell",
            points,
            [0.0056, 0.0044, 0.0036, 0.003, 0.0025, 0.002, 0.0015, 0.0008],
            6,
            shell,
        )
        rig.detail(f"feeler_{name}", feeler)
        rig.joint(f"wing_{name}", "body", (side * 0.03, -0.07, 0.106))
        wing = rig.clay(0.004, share=1.0)
        lift = 0.004 if side > 0 else 0
        wing.ball(
            f"wing_{name}",
            (0.066, 0.185, 0.0115),
            (side * 0.036, 0.095, 0.098 + lift),
            shell,
            "shell",
            (-0.075, side * 0.3, side * -0.055),
            0.01,
        )
        wing.tube(
            f"wing_{name}",
            [
                (side * 0.05, -0.05, 0.108 + lift),
                (side * 0.088, 0.05, 0.095),
                (side * 0.07, 0.2, 0.082),
            ],
            [0.005, 0.0055, 0.003],
            pale,
            "shell",
            soft=0.008,
        )
        for vein in (0.016, 0.042):
            wing.tube(
                f"wing_{name}",
                [
                    (side * 0.02, -0.055, 0.115 + lift),
                    (side * vein, 0.08, 0.117 - vein * 0.2 + lift),
                    (side * vein * 1.2, 0.22, 0.094),
                ],
                [0.0035, 0.003, 0.0015],
                dark,
                "shell",
                soft=0.006,
            )

    long = (0.15, 0.17, 0.225)
    made = legs(
        rig,
        3,
        lambda i: (-0.09 + i * 0.07, (-0.75, 0.05, 0.85)[i]),
        (0.055, 0.056),
        lambda i: (long[i] * 0.5, 0, 0.046),
    )
    for leg, shin, _, index in made:
        far = long[index]
        clay = rig.clay(0.0042, leg, share=0.55)
        clay.tube(
            leg,
            [(0, 0, 0), (far * 0.22, 0, 0.03), (far * 0.5, 0, 0.046)],
            [0.018, 0.0195, 0.01],
            shell,
            "shell",
            soft=0.008,
        )
        clay.tube(
            shin,
            [
                (far * 0.5, 0, 0.046),
                (far * 0.95, 0, -0.03),
                (far * 1.1, 0, -0.045),
                (far * 1.3, 0, -0.051),
            ],
            [0.0105, 0.0075, 0.005, 0.004],
            [shell, shell, dark, dark],
            "shell",
            soft=0.005,
        )
        spines = Shape(5)
        for spine in range(8):
            s = 0.12 + 0.1 * spine
            at = (far * (0.5 + 0.45 * s), 0, 0.046 - 0.076 * s)
            out = 0.016 if spine % 2 else -0.016
            spines.tube(
                "shell",
                [at, (at[0] + 0.012, out, at[2] - 0.006 + 0.01 * (spine % 3))],
                [0.0028, 0.0004],
                4,
                dark,
            )
        rig.detail(shin, spines, leg)
        rig.hurt(leg, [(0.02, 0, 0.01), (far * 0.45, 0, 0.04)], 0.024, "leg", leg)
        rig.hurt(
            shin, [(far * 0.5, 0, 0.04), (far * 1.1, 0, -0.035)], 0.018, "leg", leg
        )
    rig.hurt("body", [(0, 0.06, 0.08)], (0.108, 0.225, 0.048))
    rig.hurt("body", [(0, -0.12, 0.092)], (0.104, 0.078, 0.036))
    rig.hurt("head", [(0, -0.198, 0.05)], (0.05, 0.036, 0.055))

    def feel(t: float, times: float = 1) -> Pose:
        return {
            f"feeler_{n}": (
                None,
                (0.25 * swing(t, 0.2 * s, times), 0, s * 0.3 * swing(t, 0.1, times)),
            )
            for n, s in SIDES
        }

    def run(t: float) -> Pose:
        pose = gait(made, t, 0.4, 0.42) | feel(t)
        pose["body"] = (
            (0, 0, 0.004 * swing(t, 0, 2)),
            (0, 0.035 * swing(t), 0.05 * swing(t, 0.25)),
        )
        return pose

    def idle(t: float) -> Pose:
        pose = feel(t, 2) | {
            "head": (None, (0.06 * swing(t, 0, 3), 0, 0.18 * swing(t)))
        }
        pose["leg_0_left"] = (None, (0, -0.3 * max(swing(t), 0), 0))
        return pose

    def die(t: float) -> Pose:
        """Lands on its back and pulls its legs in."""
        flip, curl = ease(t / 0.45), ease((t - 0.25) / 0.6)
        hop = 0.2 * sin(pi * min(t / 0.45, 1))
        pose: Pose = {"body": ((0, 0.05 * flip, hop + 0.042 * flip), (0, pi * flip, 0))}
        for leg, shin, side, index in made:
            twitch = (1 - t) * flip * 0.3 * swing(t, index * 0.21 + (side > 0) * 0.4, 6)
            pose[leg] = (None, (0, -0.35 * curl + twitch, 0))
            pose[shin] = (None, (0, 1.5 * curl, 0))
        for name, side in SIDES:
            pose[f"wing_{name}"] = (None, (0, 0, side * 0.35 * flip))
            pose[f"feeler_{name}"] = (None, (0.5 * curl, 0, 0))
        return pose

    rig.clip("idle", 2.0, idle)
    rig.clip("run", 0.25, run)
    rig.clip("die", 1.0, die)
    rig.finish(8500)


def worm() -> None:
    """A worm that rises out of the water, 1.4 m tall. Its origin is on the surface."""
    rig = Rig("worm")
    skin, back, belly = (0.72, 0.40, 0.36), (0.40, 0.23, 0.24), (0.86, 0.62, 0.52)
    lip, throat = (0.80, 0.42, 0.36), (0.48, 0.09, 0.10)
    count, long, foot = 8, 0.17, -0.12
    names: list[str] = []
    for index in range(count):
        names.append(
            rig.joint(
                f"segment_{index}",
                names[-1] if names else None,
                (0, 0, foot + index * long),
            )
        )
    clay = rig.clay(0.008, bend=0.06, spread=0.022)
    heights = [foot - long, *(foot + index * long for index in range(count + 1))]
    wide = [
        0.168 - 0.0075 * index + (0.014 if index == 4 else 0)
        for index in range(count + 2)
    ]
    for y, share, tint in ((0, 1, skin), (-0.045, 0.86, belly), (0.045, 0.86, back)):
        points = [(0, y * w / 0.168, z) for w, z in zip(wide, heights)]
        clay.tube(
            [names[0], *names],
            points,
            [w * share for w in wide],
            tint,
            "wet",
            soft=0.02,
            ripple=(0.026, 3),
        )

    rig.joint("head", names[-1], (0, 0, foot + count * long), (0.75, 0, 0))
    mouth = rig.clay(0.0065, "head", spread=0.012)
    mouth.tube(
        "head",
        [(0, 0, -0.1), (0, 0, 0.0), (0, 0, 0.09), (0, 0, 0.16)],
        [0.105, 0.115, 0.165, 0.185],
        [skin, back, skin, lip],
        "wet",
        soft=0.03,
    )
    for index in range(26):
        a = tau * index / 26
        mouth.ball(
            "head",
            (0.023, 0.023, 0.03),
            (cos(a) * 0.183, sin(a) * 0.183, 0.19),
            lip,
            "wet",
            soft=0.016,
        )
    mouth.ball(
        "head",
        (0.168, 0.168, 0.215),
        (0, 0, 0.262),
        throat,
        "wet",
        soft=0.014,
        cut=True,
    )
    mouth.ball(
        "head",
        (0.05, 0.05, 0.1),
        (0, 0, 0.06),
        (0.1, 0.02, 0.03),
        "wet",
        soft=0.02,
        cut=True,
    )
    for index in range(7):
        a = pi / 2 + (index - 3) * 0.42
        mouth.tube(
            "head",
            [(cos(a) * 0.14, sin(a) * 0.14, 0.03), (cos(a) * 0.2, sin(a) * 0.2, 0.1)],
            [0.02, 0.012],
            back,
            "wet",
            soft=0.025,
        )
    for ring, rows in enumerate(
        (((21, 0.145, 0.05), (12, 0.082, 0.05)), ((17, 0.115, 0.055), (7, 0.05, 0.042)))
    ):
        teeth = Shape(30 + ring)
        for number, far, size in rows:
            for index in range(number):
                a = tau * (index + 0.5 * ring) / number
                up = 0.262 - 0.215 * (1 - (far / 0.168) ** 2) ** 0.5
                root = (cos(a) * far, sin(a) * far, up - 0.012)
                bend = (
                    cos(a) * (far - size * 0.25),
                    sin(a) * (far - size * 0.25),
                    up + size * 0.55,
                )
                tip = (
                    cos(a) * (far - size * 0.75),
                    sin(a) * (far - size * 0.75),
                    up + size * 0.85,
                )
                teeth.tube(
                    "bone", [root, bend, tip], [0.0145, 0.009, 0.001], 7, (1, 0.9, 0.62)
                )
        rig.joint(f"teeth_{ring}", "head", turn=(0, 0, 0), local=True)
        rig.detail(f"teeth_{ring}", teeth, "head")
    eyes = Shape(40)
    for index in range(6):
        a = tau * (index + 0.5) / 6
        eyes.ball(
            "eye",
            0.02,
            (cos(a) * 0.172, sin(a) * 0.172, 0.1),
            (0.95, 0.78, 0.36),
            sides=14,
        )
    rig.detail("head", eyes, "head")
    for index, name in enumerate(names):
        z = foot + index * long
        rig.hurt(name, [(0, 0, z), (0, 0, z + long)], 0.2 - 0.0095 * index, "body")
    rig.hurt("head", [(0, 0, 0.12)], (0.222, 0.222, 0.15), "head", "head")

    def sway(t: float, amount: float = 1.0, curl: float = 0.0) -> Pose:
        pose: Pose = {}
        for index, name in enumerate(names):
            arch = (-0.17 if index < 4 else 0.15) * amount
            nod = arch + 0.07 * amount * swing(t, -index * 0.09) + curl
            pose[name] = (None, (nod, 0.1 * amount * swing(t, 0.25 - index * 0.07), 0))
        return pose

    def gape(t: float, times: float) -> Pose:
        wide = 1 + 0.07 * swing(t, 0, times)
        return {
            "head": (None, None, (wide, wide, 2 - wide)),
            "teeth_0": (None, (0, 0, 0.3 * swing(t, 0, times))),
            "teeth_1": (None, (0, 0, -0.3 * swing(t, 0, times))),
        }

    def rise(t: float) -> Pose:
        up = 1 - (1 - min(t / 0.8, 1)) ** 3
        pose = sway(0, up, 0.16 * sin(pi * up) * (1 - up * 0.5)) | gape(0, 1)
        pose["segment_0"] = ((0, 0, -1.9 * (1 - up)), pose["segment_0"][1])
        return pose

    def attack(t: float) -> Pose:
        back = ease(t / 0.4) * (1 - ease((t - 0.45) / 0.15))
        strike = ease((t - 0.42) / 0.16) * (1 - ease((t - 0.7) / 0.3))
        pose = sway(0, 1, -0.11 * back + 0.17 * strike) | gape(0, 1)
        wide = 1 + 0.3 * strike
        pose["head"] = (None, (-0.5 * strike, 0, 0), (wide, wide, 1))
        return pose

    def die(t: float) -> Pose:
        """Thrashes, goes limp, and sinks."""
        fall, thrash = drop(t, 0.15, 0.75), (1 - ease(t / 0.6)) * 0.35
        pose = sway(0, 1 - fall)
        for index, name in enumerate(names):
            x, y, z = pose[name][1] or (0, 0, 0)
            pose[name] = (
                None,
                (x + thrash * swing(t, -index * 0.15, 3), y + 0.2 * fall, z),
            )
        pose["segment_0"] = ((0, 0, -1.9 * drop(t, 0.5, 1.0)), pose["segment_0"][1])
        return pose | gape(t, 3)

    rig.clip("idle", 2.4, lambda t: sway(t) | gape(t, 2))
    rig.clip("rise", 0.9, rise)
    rig.clip("attack", 1.0, attack)
    rig.clip("die", 1.3, die)
    rig.finish(9000)


def spider() -> None:
    """A wolf spider with a leg span of 0.9 m."""
    rig = Rig("spider")
    fur, dark, pale = (0.42, 0.33, 0.25), (0.20, 0.15, 0.12), (0.76, 0.66, 0.50)
    rig.joint("body", None, (0, 0, 0.2))
    rig.joint("belly", "body", (0, 0.1, 0.215))
    clay = rig.clay(0.0052, tufts=1300, bend=0.014)
    clay.ball("body", (0.084, 0.108, 0.056), (0, -0.01, 0.2), dark, soft=0.03)
    clay.ball("body", (0.056, 0.056, 0.05), (0, -0.095, 0.212), dark, soft=0.04)
    clay.tube(
        "body",
        [(0, -0.12, 0.252), (0, -0.03, 0.247), (0, 0.06, 0.232)],
        [0.014, 0.02, 0.012],
        pale,
        soft=0.014,
    )
    clay.tube(
        "belly", [(0, 0.07, 0.205), (0, 0.13, 0.215)], [0.03, 0.04], dark, soft=0.02
    )
    clay.ball(
        "belly",
        (0.128, 0.165, 0.108),
        (0, 0.26, 0.232),
        fur,
        turn=(0.12, 0, 0),
        soft=0.04,
    )
    clay.tube(
        "belly", [(0, 0.41, 0.21), (0, 0.44, 0.205)], [0.022, 0.013], dark, soft=0.02
    )
    for index in range(5):
        wide, y = 0.05 - 0.007 * index, 0.16 + index * 0.047
        z = 0.232 + 0.106 * (1 - ((y - 0.26) / 0.168) ** 2) ** 0.5 - 0.003
        for side in (1, -1):
            clay.tube(
                "belly",
                [(0, y, z), (side * wide, y + 0.022, z - wide * 0.24)],
                [0.0085, 0.006],
                pale,
                soft=0.006,
            )
    for side in (1, -1):
        clay.tube(
            "belly",
            [
                (side * 0.09, 0.17, 0.29),
                (side * 0.112, 0.27, 0.285),
                (side * 0.07, 0.37, 0.27),
            ],
            [0.014, 0.018, 0.01],
            dark,
            soft=0.015,
        )
        clay.tube(
            "body",
            [
                (side * 0.024, -0.135, 0.2),
                (side * 0.025, -0.16, 0.165),
                (side * 0.022, -0.155, 0.128),
            ],
            [0.024, 0.025, 0.016],
            fur,
            soft=0.01,
        )
        palp = [
            (side * 0.045, -0.12, 0.185),
            (side * 0.066, -0.185, 0.21),
            (side * 0.062, -0.225, 0.15),
            (side * 0.056, -0.24, 0.105),
        ]
        clay.tube(
            "body",
            palp,
            [0.014, 0.0135, 0.011, 0.012],
            [fur, pale, fur, dark],
            soft=0.008,
        )
    face = Shape(2)
    for x, y, z, size in (
        (0.0205, -0.139, 0.236, 0.0185),
        (0.0085, -0.151, 0.212, 0.0075),
        (0.0265, -0.145, 0.211, 0.0075),
        (0.0375, -0.108, 0.25, 0.0125),
    ):
        for side in (1, -1):
            face.ball("eye", size, (side * x, y, z), (0.50, 0.85, 0.52), sides=14)
    for side in (1, -1):
        fang = [
            (side * 0.022, -0.158, 0.135),
            (side * 0.024, -0.172, 0.112),
            (side * 0.013, -0.163, 0.085),
        ]
        face.tube("shell", fang, [0.0095, 0.0065, 0.0008], 8, (0.16, 0.06, 0.05))
    rig.detail("body", face)

    long = (1.1, 0.95, 0.98, 1.2)
    made = legs(
        rig,
        4,
        lambda i: (-0.06 + i * 0.036, (-1.0, -0.36, 0.34, 0.98)[i]),
        (0.06, 0.196),
        lambda i: (0.19 * long[i], 0, 0.125),
    )
    for leg, shin, _, index in made:
        far = long[index]
        clay.frame = rig.rest[leg]
        thigh = [
            (0, 0, 0),
            (0.05 * far, 0, 0.022),
            (0.1 * far, 0, 0.068),
            (0.145 * far, 0, 0.103),
            (0.19 * far, 0, 0.125),
        ]
        clay.tube(
            leg,
            thigh,
            [0.021, 0.0245, 0.0235, 0.02, 0.0175],
            [fur, fur, dark, fur, pale],
            soft=0.012,
        )
        calf = [
            (0.19 * far, 0, 0.125),
            (0.245 * far, 0, 0.06),
            (0.295 * far, 0, -0.01),
            (0.345 * far, 0, -0.08),
            (0.42 * far, 0, -0.185),
        ]
        clay.tube(
            shin,
            calf,
            [0.0175, 0.0165, 0.013, 0.0105, 0.006],
            [pale, dark, fur, dark, dark],
            soft=0.008,
        )
        rig.hurt(leg, [(0.03, 0, 0.012), (0.18 * far, 0, 0.12)], 0.03, "leg", leg)
        rig.hurt(
            shin, [(0.2 * far, 0, 0.115), (0.4 * far, 0, -0.16)], 0.022, "leg", leg
        )
        hook = Shape(7)
        for out in (0.006, -0.006):
            hook.tube(
                "shell",
                [
                    (0.415 * far, out * 0.4, -0.18),
                    (0.432 * far, out, -0.19),
                    (0.436 * far, out, -0.196),
                ],
                [0.0035, 0.0025, 0.0005],
                4,
                dark,
            )
        rig.detail(shin, hook, leg)
    rig.hurt("body", [(0, -0.01, 0.2)], (0.09, 0.115, 0.062))
    rig.hurt("body", [(0, -0.12, 0.2)], (0.062, 0.06, 0.066), "head")
    rig.hurt("belly", [(0, 0.26, 0.232)], (0.134, 0.178, 0.116))

    def walk(t: float) -> Pose:
        pose = gait(made, t, 0.4, 0.28)
        pose["body"] = ((0, 0, 0.012 * swing(t, 0, 2)), (0, 0.03 * swing(t), 0))
        pose["belly"] = (None, (0.05 * swing(t, 0.3, 2), 0, 0.04 * swing(t)))
        return pose

    def idle(t: float) -> Pose:
        pose: Pose = {"belly": (None, (0.06 * swing(t, 0.2), 0, 0))}
        for name, side in SIDES:
            up = max(swing(t, 0.4 * (side > 0)), 0)
            pose[f"leg_0_{name}"] = (None, (0, -0.4 * up, 0))
            pose[f"shin_0_{name}"] = (None, (0, -0.35 * up * swing(t, 0, 4), 0))
        return pose

    def attack(t: float) -> Pose:
        """Rears up, and then lunges at the player."""
        rear = ease(t / 0.35) * (1 - ease((t - 0.5) / 0.15))
        lunge = ease((t - 0.5) / 0.12) * (1 - ease((t - 0.7) / 0.3))
        pose: Pose = {
            "body": (
                (0, -0.35 * lunge + 0.06 * rear, 0.1 * rear),
                (-0.6 * rear + 0.1 * lunge, 0, 0),
            )
        }
        for name, _ in SIDES:
            pose[f"leg_0_{name}"] = (None, (0, -0.8 * rear, 0))
            pose[f"shin_0_{name}"] = (None, (0, -0.5 * rear, 0))
            pose[f"leg_1_{name}"] = (None, (0, -0.35 * rear, 0))
            pose[f"leg_3_{name}"] = (None, (0, 0.35 * rear, 0))
        return pose

    def die(t: float) -> Pose:
        """Falls on its back and closes its legs, as spiders do."""
        flip, curl = ease(t / 0.45), ease((t - 0.3) / 0.6)
        hop = 0.3 * sin(pi * min(t / 0.45, 1))
        pose: Pose = {"body": ((0, 0.1 * flip, hop - 0.075 * flip), (0, pi * flip, 0))}
        for leg, shin, _, index in made:
            twitch = 0.12 * (1 - t) * swing(t, index * 0.3, 7)
            pose[leg] = (None, (0, -0.25 * curl + twitch, 0))
            pose[shin] = (None, (0, 1.45 * curl, 0))
        return pose

    rig.clip("idle", 2.4, idle)
    rig.clip("walk", 0.5, walk)
    rig.clip("attack", 0.9, attack)
    rig.clip("die", 1.1, die)
    rig.finish(9000)


def bat() -> None:
    """A bat with a wingspan of 1.1 m. Its origin is at the middle of its body."""
    rig = Rig("bat")
    fur, dark, pale = (0.44, 0.31, 0.23), (0.24, 0.17, 0.14), (0.68, 0.52, 0.38)
    web, pink = (0.40, 0.25, 0.22), (0.72, 0.44, 0.40)
    rig.joint("body")
    rig.joint("head", "body", (0, -0.085, 0.035))
    clay = rig.clay(0.0042, tufts=1000)
    clay.tube(
        "body",
        [(0, 0.125, -0.045), (0, 0.06, -0.02), (0, -0.02, 0.008), (0, -0.075, 0.028)],
        [0.036, 0.06, 0.074, 0.062],
        [dark, fur, fur, fur],
        soft=0.04,
    )
    clay.ball("body", (0.056, 0.075, 0.045), (0, -0.02, -0.022), pale, soft=0.03)
    clay.ball("body", (0.066, 0.034, 0.056), (0, -0.075, 0.018), pale, soft=0.03)
    clay.ball("head", (0.053, 0.052, 0.047), (0, -0.125, 0.052), fur, soft=0.02)
    clay.ball("head", (0.03, 0.034, 0.024), (0, -0.168, 0.044), pale, soft=0.02)
    clay.ball("head", (0.017, 0.01, 0.012), (0, -0.2, 0.052), pink, "skin", soft=0.008)
    clay.ball(
        "head",
        (0.022, 0.03, 0.013),
        (0, -0.192, 0.021),
        (0.35, 0.08, 0.09),
        "skin",
        soft=0.006,
        cut=True,
    )
    clay.ball(
        "head",
        (0.02, 0.028, 0.008),
        (0, -0.165, 0.005),
        pale,
        turn=(0.3, 0, 0),
        soft=0.01,
    )
    face = Shape(2)
    for name, side in SIDES:
        clay.ball(
            "head",
            0.0145,
            (side * 0.03, -0.165, 0.068),
            dark,
            "skin",
            soft=0.008,
            cut=True,
        )
        face.ball(
            "eye", 0.0128, (side * 0.029, -0.163, 0.0675), (1.0, 0.78, 0.34), sides=14
        )
        face.ball(
            "dark", (0.0036, 0.004, 0.003), (side * 0.0065, -0.2085, 0.052), sides=8
        )
        face.tube(
            "bone",
            [(side * 0.0125, -0.187, 0.033), (side * 0.012, -0.19, 0.014)],
            [0.0042, 0.0005],
            6,
        )
        face.tube(
            "bone",
            [(side * 0.009, -0.183, 0.008), (side * 0.009, -0.186, 0.021)],
            [0.003, 0.0005],
            6,
        )
        rig.joint(
            f"ear_{name}",
            "head",
            (side * 0.03, -0.115, 0.085),
            (-0.12, side * 0.38, side * 0.3),
        )
        ear = rig.clay(0.0028, f"ear_{name}", share=0.6, spread=0.004)
        ear.ball(
            f"ear_{name}", (0.033, 0.015, 0.052), (0, 0, 0.03), dark, "skin", soft=0.01
        )
        ear.ball(
            f"ear_{name}",
            (0.017, 0.009, 0.036),
            (side * 0.006, 0.003, 0.072),
            dark,
            "skin",
            soft=0.022,
        )
        ear.ball(
            f"ear_{name}",
            (0.0275, 0.017, 0.05),
            (0, -0.0125, 0.038),
            pink,
            "skin",
            soft=0.006,
            cut=True,
        )
        ear.tube(
            f"ear_{name}",
            [(0, -0.008, 0.0), (0, -0.011, 0.036)],
            [0.008, 0.003],
            pink,
            "skin",
            soft=0.005,
        )

        rig.joint(f"wing_{name}", "body", (side * 0.05, -0.03, 0.03))
        rig.joint(f"wingtip_{name}", f"wing_{name}", (side * 0.29, -0.065, 0.034))
        elbow, wrist = (side * 0.17, 0.02, 0.036), (side * 0.29, -0.065, 0.034)
        clay.tube(
            f"wing_{name}",
            [(side * 0.045, -0.035, 0.028), elbow, wrist],
            [0.02, 0.0125, 0.0105],
            [fur, dark, dark],
            "skin",
            soft=0.012,
        )
        clay.tube(
            "body",
            [(side * 0.03, 0.1, -0.045), (side * 0.045, 0.15, -0.05)],
            [0.017, 0.0085],
            dark,
            soft=0.012,
        )
        for toe in range(3):
            face_toe = Shape(8)
            face_toe.tube(
                "shell",
                [
                    (side * (0.04 + toe * 0.006), 0.15, -0.05),
                    (side * (0.042 + toe * 0.009), 0.175, -0.054),
                    (side * (0.042 + toe * 0.01), 0.182, -0.066),
                ],
                [0.0038, 0.003, 0.0006],
                5,
                dark,
            )
            rig.detail("body", face_toe)
        tips = [
            (side * 0.57, 0.0, 0.03),
            (side * 0.485, 0.14, 0.026),
            (side * 0.345, 0.205, 0.022),
        ]
        fingers = Shape(4)
        for tip in tips:
            middle = tuple(
                w + (p - w) * 0.5 + (0, -0.012, 0.004)[i]
                for i, (w, p) in enumerate(zip(wrist, tip))
            )
            fingers.tube("skin", [wrist, middle, tip], [0.0072, 0.0052, 0.002], 7, dark)
            fingers.ball("skin", 0.0066, middle, dark, sides=8)
        fingers.tube(
            "skin", [wrist, (side * 0.3, -0.105, 0.042)], [0.0065, 0.0045], 6, dark
        )
        fingers.tube(
            "bone",
            [
                (side * 0.3, -0.105, 0.042),
                (side * 0.306, -0.122, 0.04),
                (side * 0.303, -0.13, 0.03),
            ],
            [0.0042, 0.003, 0.0004],
            6,
        )
        rig.detail(f"wingtip_{name}", fingers)

        def bent(at: Vector, name: str = name) -> Weights:
            """Shares of the joints at a point of the membrane, so that it folds softly."""
            out = abs(at[0])
            inner, outer = ease((out - 0.03) / 0.07), ease((out - 0.24) / 0.1)
            return {
                "body": 1 - inner,
                f"wing_{name}": inner * (1 - outer),
                f"wingtip_{name}": inner * outer,
            }

        def between(a: Point, b: Point, u: float) -> Point:
            return tuple(p + (q - p) * u for p, q in zip(a, b))

        skin = Shape(9)
        grids: list[list[list[Point]]] = []
        for first, second in zip(tips, tips[1:]):
            grids.append(
                [
                    [
                        tuple(
                            w
                            + (p - w) * v * (1 - 0.62 * u * (1 - u) * v)
                            - (0, 0, 0.09 * u * (1 - u) * v)[i]
                            for i, (w, p) in enumerate(
                                zip(wrist, between(first, second, u))
                            )
                        )
                        for u in (s / 8 for s in range(9))
                    ]
                    for v in (s / 8 for s in range(9))
                ]
            )
        inner: list[list[Point]] = []
        for row in range(9):
            v = row / 8
            near, far = (
                between((side * 0.045, -0.03, 0.026), (side * 0.045, 0.14, -0.045), v),
                between(wrist, tips[2], v),
            )
            line: list[Point] = []
            for step in range(13):
                u = step / 12
                x, y, z = between(near, far, u)
                bow = 0.085 * (1 - v) * max(1 - abs(u - 0.51) / 0.51, 0)
                line.append(
                    (x, y + bow - 0.17 * v * v * u * (1 - u), z - 0.1 * u * (1 - u) * v)
                )
            inner.append(line)
        grids.append(inner)
        for grid in grids:
            skin.cloth("web", grid, web, 0.0016)
        rig.detail(f"wing_{name}", skin, weigh=bent)
        rig.hurt(
            f"wing_{name}", [(side * 0.17, 0.045, 0.02)], (0.135, 0.105, 0.03), "wing"
        )
        rig.hurt(
            f"wingtip_{name}",
            [(side * 0.41, 0.045, 0.026)],
            (0.145, 0.105, 0.026),
            "wing",
        )
    rig.detail("head", face)
    rig.hurt("body", [(0, 0.07, -0.02), (0, -0.03, 0.005)], 0.078)
    rig.hurt("head", [(0, -0.115, 0.055), (0, -0.165, 0.045)], 0.054)
    rig.hurt("head", [(0, -0.115, 0.125)], (0.075, 0.025, 0.055))

    def flap(t: float) -> Pose:
        """The wrist trails behind, and the wing folds a little on its way up."""
        beat, late = swing(t), swing(t, -0.17)
        pose: Pose = {
            "body": ((0, 0, -0.05 * swing(t, 0.02)), (0.08 * swing(t, 0.2), 0, 0)),
            "head": (None, (-0.08 * swing(t, 0.2), 0, 0)),
        }
        for name, side in SIDES:
            pose[f"wing_{name}"] = (
                None,
                (0.12 * late, -side * (0.12 + 0.75 * beat), 0),
            )
            pose[f"wingtip_{name}"] = (
                None,
                (0, -side * 0.6 * late, side * 0.25 * max(swing(t, 0.25), 0)),
            )
            pose[f"ear_{name}"] = (None, (0.12 * late, 0, 0))
        return pose

    def die(t: float) -> Pose:
        """Folds its wings and tumbles. The game lets it fall."""
        fold = ease(t / 0.4)
        pose: Pose = {
            "body": (None, (1.2 * fold, 0, 0.5 * fold)),
            "head": (None, (0.5 * fold, 0, 0)),
        }
        for name, side in SIDES:
            pose[f"wing_{name}"] = (
                None,
                (0, -side * (0.9 * fold + 0.25 * swing(t, 0, 3) * (1 - t)), 0),
            )
            pose[f"wingtip_{name}"] = (None, (0, side * 1.5 * fold, side * 0.5 * fold))
        return pose

    rig.clip("fly", 0.34, flap)
    rig.clip("die", 0.7, die)
    rig.finish(6000)


def cranium(clay: Clay, joint: str, tint: Point) -> None:
    """A human skull without its jaw. Its origin is where it sits on the neck."""
    hollow = (0.10, 0.075, 0.06)
    clay.ball(
        joint,
        (0.077, 0.096, 0.082),
        (0, 0.022, 0.126),
        tint,
        "bone",
        soft=0.02,
    )
    clay.ball(
        joint,
        (0.066, 0.056, 0.06),
        (0, -0.04, 0.136),
        tint,
        "bone",
        soft=0.04,
    )
    clay.tube(
        joint,
        [
            (-0.052, -0.082, 0.114),
            (0, -0.1, 0.119),
            (0.052, -0.082, 0.114),
        ],
        (0.012, 0.0125, 0.012),
        tint,
        "bone",
        soft=0.014,
    )
    clay.ball(
        joint,
        (0.038, 0.036, 0.036),
        (0, -0.07, 0.046),
        tint,
        "bone",
        soft=0.02,
    )
    clay.tube(
        joint,
        [(0, -0.1, 0.112), (0, -0.113, 0.084)],
        (0.0095, 0.007),
        tint,
        "bone",
        soft=0.01,
    )
    for side in (1, -1):
        cheek = [
            (side * 0.068, -0.005, 0.082),
            (side * 0.066, -0.055, 0.076),
            (side * 0.036, -0.09, 0.064),
        ]
        clay.tube(joint, cheek, (0.0095, 0.0125, 0.013), tint, "bone", soft=0.012)
        clay.ball(
            joint,
            (0.018, 0.034, 0.034),
            (side * 0.083, -0.042, 0.115),
            tint,
            "bone",
            soft=0.02,
            cut=True,
        )
        clay.ball(
            joint,
            (0.0225, 0.036, 0.0195),
            (side * 0.0335, -0.102, 0.092),
            hollow,
            "bone",
            (0, side * 0.25, side * 0.2),
            0.007,
            True,
        )
        clay.ball(
            joint,
            (0.0075, 0.02, 0.0135),
            (side * 0.0058, -0.112, 0.064),
            hollow,
            "bone",
            (0, side * -0.25, 0),
            0.004,
            True,
        )
    clay.ball(
        joint,
        (0.03, 0.045, 0.02),
        (0, -0.02, 0.028),
        hollow,
        "bone",
        soft=0.012,
        cut=True,
    )


def slime() -> None:
    """A slime, 0.8 m wide. It has eaten a guard before."""
    rig = Rig("slime")
    gel, deep, light = (0.40, 0.56, 0.20), (0.17, 0.29, 0.10), (0.66, 0.78, 0.34)
    rig.joint("body")
    rig.joint("crown", "body", (0, 0, 0.2))
    clay = rig.clay(0.0095, bend=0.09, spread=0.03)
    clay.ball("body", (0.3, 0.29, 0.2), (0, 0.01, 0.13), gel, "gel", soft=0.06)
    clay.ball("crown", (0.225, 0.215, 0.19), (0.015, 0.01, 0.24), gel, "gel", soft=0.1)
    clay.ball("body", (0.37, 0.35, 0.05), (0, 0, 0.03), light, "gel", soft=0.12)
    for index in range(11):
        a = tau * index / 11 + 0.3
        far = 0.34 + 0.06 * sin(index * 2.3)
        size = 0.058 + 0.02 * sin(index * 1.7)
        clay.ball(
            "body",
            (size * 1.25, size, 0.032),
            (cos(a) * far, sin(a) * far, 0.022),
            light,
            "gel",
            (0, 0, a),
            0.07,
        )
        high, wide = 0.2 + 0.08 * sin(index * 2.9), 0.27
        run = [
            (cos(a) * wide * 0.92, sin(a) * wide * 0.92, high),
            (cos(a) * wide * 1.06, sin(a) * wide * 1.06, high - 0.09),
        ]
        clay.tube("body", run, [0.018, 0.032], light, "gel", soft=0.05)
    clay.tube(
        "crown",
        [(0.03, 0, 0.4), (0.055, -0.01, 0.455), (0.1, -0.03, 0.462)],
        [0.055, 0.026, 0.013],
        light,
        "gel",
        soft=0.05,
    )
    for side in (1, -1):
        clay.tube(
            "crown",
            [
                (side * 0.165, -0.16, 0.335),
                (side * 0.095, -0.215, 0.35),
                (side * 0.035, -0.22, 0.315),
            ],
            [0.018, 0.027, 0.018],
            gel,
            "gel",
            soft=0.04,
        )
    clay.ball(
        "body",
        (0.135, 0.12, 0.046),
        (0, -0.3, 0.145),
        deep,
        "gel",
        (0.15, 0, 0),
        0.02,
        True,
    )
    for x, thick in ((-0.07, 0.009), (-0.015, 0.006), (0.055, 0.01)):
        clay.tube(
            "body",
            [(x, -0.262, 0.2), (x * 1.05, -0.268, 0.145), (x, -0.258, 0.09)],
            [thick * 1.6, thick * 0.75, thick * 1.7],
            light,
            "gel",
            soft=0.02,
        )
    for x, y, z, size in (
        (-0.2, -0.17, 0.12, 0.026),
        (0.24, -0.1, 0.17, 0.034),
        (0.17, -0.08, 0.36, 0.02),
        (-0.23, 0.0, 0.25, 0.03),
        (-0.13, -0.07, 0.4, 0.018),
        (0.26, 0.1, 0.1, 0.03),
    ):
        clay.ball(
            "body" if z < 0.3 else "crown", size, (x, y, z), light, "gel", soft=0.012
        )
    clay.ball("body", (4, 4, 1), (0, 0, -1), light, "gel", soft=0.02, cut=True)

    rig.joint("meal", "crown", (-0.17, -0.02, 0.32), (-0.1, -0.6, -0.25))
    skull = rig.clay(0.0045, "meal", share=0.5)
    cranium(skull, "meal", (0.80, 0.76, 0.58))
    bones = rig.clay(0.006, share=0.4)
    bones.tube(
        "body",
        [(0.2, 0.05, 0.2), (0.33, -0.03, 0.3)],
        [0.016, 0.013],
        (0.80, 0.76, 0.58),
        "bone",
        soft=0.01,
    )
    for out in (0.014, -0.014):
        bones.ball(
            "body",
            0.019,
            (0.335 + out * 0.6, -0.035 + out, 0.305),
            (0.80, 0.76, 0.58),
            "bone",
            soft=0.012,
        )

    rig.joint("face", "crown", (0, -0.2, 0.27))
    face = Shape(2)
    for x, z, size in ((0.092, 0.275, 0.054), (-0.088, 0.282, 0.043)):
        y = -0.196
        face.ball("eye", size, (x, y, z), (0.92, 0.94, 0.62), sides=20)
        face.ball(
            "plain",
            (size * 0.36, size * 0.2, size * 0.62),
            (x * 0.94, y - size * 0.89, z - size * 0.08),
            (0.03, 0.04, 0.02),
            sides=12,
        )
    rig.detail("face", face)
    rig.hurt("meal", [(0, 0.0, 0.11)], (0.085, 0.115, 0.105), "body", "meal")
    rig.hurt("body", [(0.2, 0.05, 0.2), (0.34, -0.03, 0.31)], 0.035)
    rig.hurt("body", [(0, 0, 0.12)], (0.375, 0.365, 0.21))
    rig.hurt("body", [(0, 0, 0.03)], (0.475, 0.455, 0.062))
    rig.hurt("crown", [(0.015, 0.0, 0.25)], (0.255, 0.25, 0.225), "body")
    rig.hurt("face", [(-0.088, -0.196, 0.282), (0.092, -0.196, 0.275)], 0.055, "eyes")

    def squash(amount: float) -> Point:
        wide = 1 - amount * 0.45
        return (wide, wide, 1 + amount)

    def idle(t: float) -> Pose:
        return {
            "body": (None, None, squash(0.06 * swing(t))),
            "crown": (
                None,
                (0.05 * swing(t, 0.2), 0.07 * swing(t, 0.35), 0),
                squash(0.04 * swing(t, -0.15)),
            ),
            "face": ((0, 0, 0.008 * swing(t, 0.4)), None),
            "meal": (None, (0.12 * swing(t, 0.1), 0.08 * swing(t), 0)),
        }

    def hop(t: float) -> Pose:
        """Crouches, leaps, and wobbles after it lands. The top follows late."""

        def at(t: float) -> Point:
            air = sin(pi * min(max((t - 0.25) / 0.45, 0), 1))
            land = sin(pi * min(max((t - 0.7) / 0.3, 0), 1))
            return air, 0.25 * air - 0.35 * sin(
                pi * min(max(t, 0) / 0.25, 1)
            ) - 0.4 * land

        air, now = at(t)
        late = at(t - 0.08)[1]
        return {
            "body": ((0, 0, 0.42 * air), None, squash(now)),
            "crown": (None, (0.25 * late, 0, 0), squash(0.6 * (late - now))),
            "face": ((0, 0, 0.12 * (late - now)), None),
            "meal": (None, (0.4 * late, 0, 0)),
        }

    def die(t: float) -> Pose:
        """Melts into a puddle."""
        flat = ease(t / 0.75)
        wide = 1 + 0.6 * flat
        return {
            "body": (None, None, (wide, wide, max(1 - flat, 0.05))),
            "crown": (
                None,
                (0.3 * flat, 0, 0),
                (1 + 0.3 * flat, 1 + 0.3 * flat, 1 - 0.4 * flat),
            ),
            "face": ((0, -0.05 * flat, -0.06 * flat), None, (1, 1, 1 - 0.5 * flat)),
            "meal": (None, (0.8 * flat, 0, 0)),
        }

    rig.clip("idle", 1.8, idle)
    rig.clip("hop", 0.9, hop)
    rig.clip("die", 0.8, die)
    rig.finish(7000)


def skeleton() -> None:
    """A guard, 1.8 m tall with his helmet, that falls apart when he is beaten."""
    rig = Rig("skeleton")
    old, brown = (0.80, 0.73, 0.58), (0.58, 0.49, 0.36)

    def part(
        name: str,
        parent: str | None,
        at: Point,
        turn: Point = (0, 0, 0),
        voxel: float = 0.0055,
        share: float = 1.0,
    ) -> Clay:
        rig.joint(name, parent, at, turn, local=True)
        return rig.clay(voxel, name, share=share, spread=0.008)

    def long_bone(
        clay: Clay,
        joint: str,
        start: Point,
        end: Point,
        thick: float,
        knuckle: float = 1.0,
    ) -> None:
        """A shaft that widens toward both ends, with two knuckles at the lower one."""
        points = [
            tuple(a + (b - a) * s for a, b in zip(start, end))
            for s in (0, 0.12, 0.35, 0.65, 0.88, 1)
        ]
        clay.tube(
            joint,
            points,
            [thick * s for s in (1.45, 1.05, 0.85, 0.82, 1.05, 1.35)],
            [brown, old, old, old, old, brown],
            "bone",
            soft=0.012,
        )
        clay.ball(joint, thick * 1.55, start, old, "bone", soft=0.012)
        for side in (1, -1):
            at = (end[0] + side * thick * 0.85 * knuckle, end[1], end[2])
            clay.ball(
                joint,
                (thick * 0.95, thick * 1.45, thick * 1.2),
                at,
                old,
                "bone",
                soft=0.008,
            )

    hips = part("hips", None, (0, 0, 0.92), share=1.3)
    hips.ball(
        "hips", (0.042, 0.03, 0.055), (0, 0.055, 0.03), old, "bone", (-0.25, 0, 0)
    )
    for side in (1, -1):
        hips.ball(
            "hips",
            (0.078, 0.021, 0.07),
            (side * 0.078, 0.028, 0.055),
            old,
            "bone",
            (0.25, side * 0.35, side * 0.75),
            0.016,
        )
        hips.tube(
            "hips",
            [
                (side * 0.12, -0.01, 0.105),
                (side * 0.13, -0.035, 0.06),
                (side * 0.095, -0.02, -0.02),
            ],
            [0.012, 0.014, 0.022],
            old,
            "bone",
            soft=0.02,
        )
        hips.tube(
            "hips",
            [
                (side * 0.09, -0.02, -0.025),
                (side * 0.05, -0.062, -0.035),
                (0, -0.07, -0.032),
            ],
            [0.02, 0.012, 0.014],
            old,
            "bone",
            soft=0.012,
        )
        hips.tube(
            "hips",
            [
                (side * 0.09, 0.0, -0.03),
                (side * 0.068, 0.012, -0.085),
                (side * 0.032, -0.045, -0.055),
            ],
            [0.019, 0.016, 0.01],
            old,
            "bone",
            soft=0.01,
        )
    hips.ball(
        "hips",
        (0.055, 0.035, 0.05),
        (0, -0.02, 0.0),
        brown,
        "bone",
        soft=0.01,
        cut=True,
    )
    gear = Shape(1)
    belt = [
        (0.138 * sin(tau * s / 24), 0.012 - 0.098 * cos(tau * s / 24), 0.098)
        for s in range(25)
    ]
    gear.tube("wood", belt, [(0.007, 0.024)] * 25, 6, (0.62, 0.42, 0.30))
    gear.block(
        "gold",
        (0.056, 0.014, 0.056),
        (0, -0.095, 0.098),
        bevel=0.006,
        tint=(0.7, 0.62, 0.5),
    )
    rags = [
        [
            (
                (c / 8 - 0.5) * (0.2 + 0.05 * r / 9),
                -0.1 - 0.011 * sin(c * 0.9 + r * 0.25) - 0.012 * r / 9,
                0.095 - r * 0.047 + (0.035 * (c % 3) if r == 9 else 0),
            )
            for c in range(9)
        ]
        for r in range(10)
    ]
    gear.cloth("cloth", rags, (0.42, 0.13, 0.12), 0.002)
    rig.detail("hips", gear, "hips")

    chest = part("chest", "hips", (0, 0, 0.08), voxel=0.0058, share=1.5)
    for index in range(13):
        z, y = 0.01 + index * 0.039, 0.045 + 0.016 * sin(index * 0.55)
        chest.ball("chest", (0.025, 0.021, 0.0165), (0, y, z), old, "bone", soft=0.012)
        chest.tube(
            "chest",
            [(0, y + 0.015, z), (0, y + 0.048, z - 0.016)],
            [0.0085, 0.006],
            brown,
            "bone",
            soft=0.006,
        )
        for side in (1, -1):
            chest.tube(
                "chest",
                [(0, y + 0.01, z), (side * 0.038, y + 0.02, z + 0.004)],
                [0.008, 0.006],
                old,
                "bone",
                soft=0.006,
            )
    for index in range(8):
        up, wide = 0.15 + index * 0.034, 0.105 + 0.038 * sin(pi * (index + 1.4) / 9.5)
        for side in (1, -1):
            curve = [
                (
                    side * wide * sin(a),
                    0.052 - 0.1 * (1 - cos(a)),
                    up + 0.02 - 0.034 * (1 - cos(a)),
                )
                for a in (0.12, 0.55, 1.05, 1.55, 2.05, 2.5, 2.95 if index > 1 else 2.6)
            ]
            chest.tube(
                "chest",
                curve,
                [0.0092, 0.0098, 0.0098, 0.0095, 0.009, 0.0082, 0.0075],
                [old] * 5 + [brown, brown],
                "bone",
                soft=0.006,
            )
    chest.tube(
        "chest",
        [(0, -0.15, 0.395), (0, -0.158, 0.33), (0, -0.15, 0.2), (0, -0.146, 0.175)],
        [0.019, 0.0145, 0.0135, 0.006],
        old,
        "bone",
        soft=0.01,
    )
    for side in (1, -1):
        chest.tube(
            "chest",
            [
                (side * 0.015, -0.148, 0.402),
                (side * 0.08, -0.115, 0.418),
                (side * 0.13, -0.05, 0.418),
                (side * 0.19, -0.004, 0.418),
            ],
            [0.0125, 0.0095, 0.01, 0.0125],
            old,
            "bone",
            soft=0.008,
        )
        chest.ball(
            "chest",
            (0.054, 0.0085, 0.078),
            (side * 0.11, 0.088, 0.33),
            old,
            "bone",
            (0.1, side * 0.2, side * 0.3),
            0.01,
        )
        chest.tube(
            "chest",
            [
                (side * 0.075, 0.098, 0.372),
                (side * 0.15, 0.075, 0.405),
                (side * 0.2, 0.02, 0.42),
            ],
            [0.0085, 0.01, 0.0135],
            old,
            "bone",
            soft=0.008,
        )

    head = part("skull", "chest", (0, 0.02, 0.485), voxel=0.0042, share=1.2)
    cranium(head, "skull", old)
    cap = Shape(3)
    helmet = [
        (0.094, 0.138),
        (0.098, 0.15),
        (0.0955, 0.178),
        (0.081, 0.212),
        (0.053, 0.237),
        (0.018, 0.25),
        (0.008, 0.262),
    ]
    faces = cap.lathe("iron", helmet, 28, tint=(0.92, 0.9, 0.88))
    cap.move(faces, place(scale=(0.93, 1.13, 1)))
    rim = [
        (0.0975 * sin(tau * s / 32) * 0.95, -0.0975 * cos(tau * s / 32) * 1.14, 0.138)
        for s in range(33)
    ]
    cap.tube("iron", rim, [(0.0065, 0.0125)] * 33, 6, (0.75, 0.7, 0.66))
    cap.tube(
        "iron",
        [
            (0, -0.112, 0.15),
            (0, -0.095, 0.2),
            (0, -0.05, 0.24),
            (0, 0.0, 0.253),
            (0, 0.055, 0.24),
            (0, 0.112, 0.15),
        ],
        [(0.011, 0.005)] * 6,
        6,
        (0.75, 0.7, 0.66),
    )
    cap.block(
        "iron",
        (0.02, 0.009, 0.072),
        (0, -0.12, 0.103),
        (0.06, 0, 0),
        (0.75, 0.7, 0.66),
        0.004,
    )
    for index in range(14):
        a = tau * (index + 0.5) / 14
        cap.ball(
            "iron",
            0.0052,
            (sin(a) * 0.099, -cos(a) * 0.118, 0.139),
            (0.9, 0.88, 0.85),
            sides=6,
        )
    for side in (1, -1):
        cap.ball(
            "eye", 0.0095, (side * 0.033, -0.079, 0.091), (0.6, 0.95, 0.9), sides=12
        )
    for index in range(8):
        x = (index - 3.5) * 0.0098
        cap.tube(
            "bone",
            [(x, -0.1 + abs(x) * 0.42, 0.03), (x, -0.102 + abs(x) * 0.42, 0.012)],
            [(0.0048, 0.004), (0.0042, 0.0025)],
            6,
            (0.98, 0.88, 0.66),
        )
    rig.detail("skull", cap, "skull")

    jaw = part("jaw", "skull", (0, -0.012, 0.062), voxel=0.0042, share=0.7)
    for side in (1, -1):
        jaw.tube(
            "jaw",
            [
                (side * 0.06, 0.004, 0.012),
                (side * 0.057, -0.006, -0.034),
                (side * 0.036, -0.055, -0.054),
                (0, -0.088, -0.056),
            ],
            [0.0105, 0.0125, 0.0125, 0.015],
            old,
            "bone",
            soft=0.012,
        )
    jaw.ball("jaw", (0.02, 0.012, 0.014), (0, -0.092, -0.06), old, "bone", soft=0.014)
    lower = Shape(4)
    for index in range(8):
        x = (index - 3.5) * 0.0092
        lower.tube(
            "bone",
            [(x, -0.089 + abs(x) * 0.5, -0.046), (x, -0.089 + abs(x) * 0.5, -0.03)],
            [(0.0044, 0.0036), (0.004, 0.0024)],
            6,
            (0.98, 0.88, 0.66),
        )
    rig.detail("jaw", lower, "jaw")

    for name, side in SIDES:
        arm = part(
            f"arm_{name}",
            "chest",
            (side * 0.2, 0.01, 0.4),
            (0, -side * 0.12, 0),
            share=0.6,
        )
        long_bone(arm, f"arm_{name}", (0, 0, 0), (0, 0, -0.285), 0.0148)
        fore = part(
            f"forearm_{name}", f"arm_{name}", (0, 0, -0.3), (-0.9, 0, 0), 0.0045, 0.9
        )
        joint = f"forearm_{name}"
        fore.tube(
            joint,
            [(0.013, 0.012, 0.012), (0.012, 0.004, -0.1), (0.012, 0, -0.245)],
            [0.013, 0.0085, 0.0095],
            old,
            "bone",
            soft=0.008,
        )
        fore.tube(
            joint,
            [(-0.012, 0, -0.008), (-0.016, -0.004, -0.12), (-0.012, 0, -0.248)],
            [0.0105, 0.008, 0.0125],
            old,
            "bone",
            soft=0.008,
        )
        fore.ball(
            joint, (0.026, 0.0125, 0.018), (0, 0, -0.27), brown, "bone", soft=0.01
        )
        for finger in range(5):
            x = (finger - 1.6) * 0.0145
            knuckle, bend = (x * 1.25, -0.004, -0.327), (x * 1.3, -0.036, -0.352)
            if finger == 4:
                knuckle, bend = (0.036, -0.02, -0.305), (0.036, -0.044, -0.325)
            fore.tube(
                joint,
                [
                    (x * 0.8, 0, -0.278),
                    knuckle,
                    bend,
                    (bend[0], bend[1] - 0.018, bend[2] + 0.024),
                ],
                [0.0068, 0.0072, 0.0062, 0.0048],
                old,
                "bone",
                soft=0.004,
            )
        thigh = part(
            f"thigh_{name}", "hips", (side * 0.1, 0, -0.04), (-0.08, 0, 0), share=0.7
        )
        long_bone(thigh, f"thigh_{name}", (0, 0, -0.015), (0, 0, -0.4), 0.0185)
        thigh.ball(
            f"thigh_{name}", 0.023, (-side * 0.018, 0, 0.005), old, "bone", soft=0.014
        )
        shin = part(
            f"shin_{name}", f"thigh_{name}", (0, 0, -0.42), (0.16, 0, 0), 0.005, 0.95
        )
        joint = f"shin_{name}"
        long_bone(shin, joint, (0, 0, -0.022), (0, 0.004, -0.385), 0.0155, 0.7)
        shin.tube(
            joint,
            [
                (side * 0.026, 0.01, -0.04),
                (side * 0.027, 0.012, -0.2),
                (side * 0.021, 0.008, -0.39),
            ],
            [0.009, 0.0065, 0.01],
            old,
            "bone",
            soft=0.006,
        )
        shin.ball(
            joint, (0.021, 0.0125, 0.024), (0, -0.026, 0.0), old, "bone", soft=0.006
        )
        shin.tube(
            joint,
            [(0, 0.045, -0.425), (0, 0.0, -0.41), (0, -0.05, -0.418)],
            [0.019, 0.022, 0.017],
            old,
            "bone",
            soft=0.014,
        )
        for toe in range(5):
            x = (toe - 2) * 0.0125
            shin.tube(
                joint,
                [
                    (x * 0.8, -0.045, -0.42),
                    (x * 1.3, -0.1, -0.428),
                    (x * 1.5, -0.145 + abs(toe - 1.5) * 0.006, -0.433),
                ],
                [0.0085, 0.0075, 0.0055],
                old,
                "bone",
                soft=0.004,
            )
        rig.hurt(f"arm_{name}", [(0, 0, 0), (0, 0, -0.28)], 0.04, "arm", f"arm_{name}")
        rig.hurt(
            f"forearm_{name}",
            [(0, 0, -0.02), (0, -0.01, -0.33)],
            0.046,
            "arm",
            f"forearm_{name}",
        )
        rig.hurt(
            f"thigh_{name}",
            [(0, 0, -0.02), (0, 0, -0.38)],
            0.046,
            "leg",
            f"thigh_{name}",
        )
        rig.hurt(joint, [(0, 0, -0.01), (0, 0, -0.39)], 0.044, "leg", joint)
        rig.hurt(joint, [(0, 0.03, -0.42), (0, -0.12, -0.425)], 0.042, "leg", joint)
    guard = Shape(5)
    for index in range(3):
        faces = guard.lathe(
            "iron",
            [
                (0.082 - index * 0.006, -0.035),
                (0.086 - index * 0.006, -0.03),
                (0.066 - index * 0.004, 0.018),
                (0.03, 0.04),
            ],
            18,
            tint=(0.95, 0.92, 0.9),
        )
        guard.move(
            faces,
            place(
                (-0.018 - index * 0.012, 0, 0.03 - index * 0.034),
                (0, -0.35 - index * 0.2, 0),
                (0.95, 1.05, 1),
            ),
        )
    rig.detail("arm_right", guard, "arm_right")

    rig.joint(
        "sword", "forearm_right", (0, -0.025, -0.325), (1.35, 0, -0.5), local=True
    )
    sword = Shape(9)
    sword.tube(
        "wood",
        [(0, 0, -0.07 + s * 0.0145) for s in range(11)],
        [0.0135 if s % 2 else 0.0155 for s in range(11)],
        10,
        (0.42, 0.26, 0.2),
    )
    sword.ball(
        "iron", (0.016, 0.026, 0.024), (0, 0, -0.092), (0.95, 0.9, 0.85), sides=12
    )
    sword.tube(
        "iron",
        [(0, -0.1, 0.09), (0, -0.05, 0.08), (0, 0.05, 0.08), (0, 0.1, 0.09)],
        [0.0085, 0.011, 0.011, 0.0085],
        8,
        (0.95, 0.9, 0.85),
    )
    blade = []
    for index in range(14):
        z = 0.088 + index * 0.046
        nick = 0.0035 * (index in (4, 7, 8))
        wide = (
            0.026 - 0.0007 * index - nick if index < 12 else (0.012, 0.0015)[index - 12]
        )
        deep = 0.0052 if index < 12 else 0.002
        blade.append(
            [
                (deep, -wide * 0.4, z),
                (deep * 0.45, 0, z),
                (deep, wide * 0.4, z),
                (0, wide, z),
                (-deep, wide * 0.4, z),
                (-deep * 0.45, 0, z),
                (-deep, -wide * 0.4, z),
                (0, -wide, z),
            ]
        )
    sword.rings("steel", blade, (0.92, 0.9, 0.86), smooth=False)
    rig.detail("sword", sword, "sword")
    rig.hurt("sword", [(0, 0, 0.1), (0, 0, 0.7)], 0.034, None, "sword")

    rig.joint(
        "shield",
        "forearm_left",
        (0.0, -0.165, -0.345),
        (pi / 2 + 0.9, 0, 0),
        local=True,
    )
    shield = Shape(10)
    for index in range(7):
        x = (index - 3) * 0.067
        tall = 2 * (0.236**2 - (abs(x) + 0.012 if abs(x) < 0.19 else 0.205) ** 2) ** 0.5
        shade = 0.86 + 0.1 * sin(index * 2.6)
        shield.block(
            "wood",
            (0.0655, tall, 0.018),
            (x, 0, 0.03 - x * x * 0.55),
            (0, x * 1.05, 0),
            (0.72 * shade, 0.56 * shade, 0.42 * shade),
            0.004,
            0.001,
            along=1,
        )
    rim = [
        (
            0.236 * cos(tau * s / 40),
            0.236 * sin(tau * s / 40),
            0.026 - 0.0306 * cos(tau * s / 40) ** 2,
        )
        for s in range(41)
    ]
    shield.tube("iron", rim, [(0.014, 0.017)] * 41, 8, (0.85, 0.8, 0.76))
    shield.lathe(
        "iron",
        [
            (0.082, 0.032),
            (0.084, 0.042),
            (0.066, 0.046),
            (0.056, 0.066),
            (0.03, 0.086),
            (0.01, 0.092),
        ],
        24,
        tint=(0.95, 0.92, 0.9),
    )
    for index in range(12):
        a = tau * index / 12
        shield.ball(
            "iron",
            0.0095,
            (cos(a) * 0.235, sin(a) * 0.235, 0.043 - 0.03 * cos(a) ** 2),
            (1, 0.97, 0.94),
            sides=8,
        )
    rig.detail("shield", shield, "shield")
    rig.hurt("shield", [(0, 0, 0.03)], (0.262, 0.262, 0.09), None, "shield")
    rig.hurt("skull", [(0, 0.0, 0.14)], (0.1, 0.125, 0.125), "head", "skull")
    rig.hurt("jaw", [(0, -0.05, -0.035)], (0.06, 0.06, 0.035), "head", "jaw")
    rig.hurt("chest", [(0, -0.045, 0.3)], (0.17, 0.145, 0.19), None, "chest")
    rig.hurt("chest", [(0, 0.05, 0.02), (0, 0.05, 0.14)], 0.04, None, "chest")
    rig.hurt("hips", [(0, -0.1, -0.13)], (0.115, 0.035, 0.24), None, "hips")
    rig.hurt("arm_right", [(-0.02, 0, 0.0)], (0.11, 0.095, 0.085), "arm", "arm_right")
    rig.hurt("hips", [(0, 0, 0.03)], (0.155, 0.12, 0.125), None, "hips")

    def idle(t: float) -> Pose:
        breath = swing(t)
        return {
            "hips": ((0, 0, 0.006 * breath), None),
            "chest": (None, (0.03 * breath, 0, 0.04 * swing(t, 0.2))),
            "skull": (None, (0.04 * swing(t, 0.3), 0.08 * swing(t, 0.1), 0)),
            "jaw": (None, (0.12 * max(swing(t, 0.1, 3), 0), 0, 0)),
            "arm_right": (None, (0.06 * breath, 0, 0)),
            "arm_left": (None, (-0.25 + 0.05 * breath, 0, 0)),
        }

    def walk(t: float) -> Pose:
        pose: Pose = {
            "hips": (
                (0, 0, 0.022 * swing(t, 0.1, 2) - 0.01),
                (0.03, 0, 0.09 * swing(t)),
            ),
            "chest": (None, (0.08, 0.03 * swing(t), -0.16 * swing(t))),
            "skull": (
                None,
                (-0.06 + 0.05 * swing(t, 0, 2), 0.08 * swing(t, 0.25), 0.08 * swing(t)),
            ),
            "jaw": (None, (0.12 * max(swing(t, 0, 2), 0), 0, 0)),
            "arm_right": (None, (-0.3 * swing(t), 0, 0)),
            "arm_left": (None, (-0.35 + 0.14 * swing(t), 0, 0)),
        }
        for name, phase in (("left", 0.0), ("right", 0.5)):
            pose[f"thigh_{name}"] = (None, (0.42 * swing(t, phase), 0, 0))
            pose[f"shin_{name}"] = (None, (0.55 * max(swing(t, phase + 0.75), 0), 0, 0))
        return pose

    def attack(t: float) -> Pose:
        """Raises the sword long enough to be seen, and then cuts down."""
        lift, cut = ease(t / 0.42), ease((t - 0.5) / 0.14)
        back = 1 - ease((t - 0.72) / 0.28)
        return {
            "hips": ((0, (0.04 * lift - 0.22 * cut) * back, -0.03 * cut * back), None),
            "chest": (
                None,
                (
                    (-0.14 * lift + 0.42 * cut) * back,
                    0,
                    (-0.35 * lift + 0.65 * cut) * back,
                ),
            ),
            "arm_right": (None, ((-2.4 * lift + 1.75 * cut) * back, 0, 0)),
            "forearm_right": (None, (-0.35 * lift * (1 - cut), 0, 0)),
            "arm_left": (None, (-0.25 + 0.4 * lift * back, 0, 0)),
            "thigh_left": (None, (-0.35 * cut * back, 0, 0)),
            "thigh_right": (None, (0.3 * cut * back, 0, 0)),
            "jaw": (None, (0.45 * lift * back, 0, 0)),
        }

    def die(t: float) -> Pose:
        """Every bone leaves its joint and falls with its own turn."""
        fall, late = drop(t, 0.05, 0.6), drop(t, 0.15, 0.72)
        hop = 0.05 * sin(pi * min(max((t - 0.72) / 0.2, 0), 1))
        pose: Pose = {
            "hips": ((0, 0, -0.84 * fall), (0.25 * t, 0.3 * t, 0)),
            "chest": (
                (0.05 * t, 0.1 * t, -0.05 * t),
                (-1.35 * drop(t, 0.1, 0.65), 0.1 * t, 0.2 * t),
            ),
            "skull": (
                (0.22 * late, 0.06 * late, 0.12 * late + hop),
                (0.5 * late, -0.3 * late, 0.6 * late),
            ),
            "jaw": ((-0.03 * late, 0, -0.03 * late), (0.5 * late, 0, 0.3 * late)),
            "sword": ((-0.12 * late, 0, hop), (0.4 * late, 0, 0.7 * late)),
            "shield": ((0.1 * late, 0, hop), (0.5 * late, 0.4 * late, 0)),
        }
        for name, side in SIDES:
            pose[f"thigh_{name}"] = (
                (side * 0.06 * fall, 0, 0.03 * fall),
                (-1.42 * fall, 0, side * 0.55 * fall),
            )
            pose[f"shin_{name}"] = (
                None,
                (0.1 * fall, side * 0.2 * fall, side * 0.5 * fall),
            )
            pose[f"arm_{name}"] = (
                (side * 0.05 * fall, 0, 0),
                (1.3 * fall, 0, side * 0.6 * fall),
            )
            pose[f"forearm_{name}"] = ((side * 0.05 * fall, 0, 0), (0.8 * fall, 0, 0))
        return pose

    rig.clip("idle", 2.4, idle)
    rig.clip("walk", 1.1, walk)
    rig.clip("attack", 1.1, attack)
    rig.clip("die", 1.0, die)
    rig.finish(15000)


def chest() -> None:
    """A treasure chest, 0.9 m wide. The clips `wake` and `bite` make it a mimic."""
    rig = Rig("chest")
    wood, iron = (0.85, 0.74, 0.62), (0.95, 0.92, 0.88)
    box = Shape(1)
    for index in range(4):
        z = 0.06 + index * 0.105
        for y in (-0.25, 0.25):
            box.block(
                "wood",
                (0.84, 0.04, 0.10),
                (0, y, z),
                (0, 0, 0),
                wood,
                0.008,
                0.003,
                along=0,
            )
        for x in (-0.42, 0.42):
            box.block(
                "wood",
                (0.04, 0.48, 0.10),
                (x, 0, z),
                (0, 0, 0),
                wood,
                0.008,
                0.003,
                along=1,
            )
    box.block("wood", (0.82, 0.48, 0.04), (0, 0, 0.03), tint=(0.5, 0.42, 0.36))
    for x in (-0.4, 0.4):
        for y in (-0.255, 0.255):
            box.block("iron", (0.09, 0.055, 0.44), (x, y, 0.22), tint=iron, bevel=0.008)
    for x in (-0.14, 0.14):
        box.block("iron", (0.06, 0.05, 0.44), (x, -0.258, 0.22), tint=iron, bevel=0.008)
    box.block("iron", (0.14, 0.03, 0.15), (0, -0.28, 0.345), tint=iron, bevel=0.012)
    box.ball("dark", (0.014, 0.008, 0.02), (0, -0.296, 0.345), sides=8)
    rig.joint("box")
    rig.detail("box", box)
    lid = Shape(2)
    arc = [(pi * s / 7) for s in range(8)]
    for index in range(7):
        middle = pi * (index + 0.5) / 7
        lid.block(
            "wood",
            (0.84, 0.122, 0.035),
            (0, -0.25 - 0.25 * cos(middle), 0.225 * sin(middle)),
            (pi / 2 - middle, 0, 0),
            wood,
            0.008,
            along=0,
        )
        for x in (-0.4, -0.14, 0.14, 0.4):
            lid.block(
                "iron",
                (0.09 if abs(x) > 0.3 else 0.06, 0.124, 0.03),
                (x, -0.25 - 0.268 * cos(middle), 0.243 * sin(middle)),
                (pi / 2 - middle, 0, 0),
                iron,
                0.006,
            )
    for x in (-0.41, 0.41):
        half = [(x - 0.015, -0.25 - 0.235 * cos(a), 0.21 * sin(a)) for a in arc]
        other = [(x + 0.015, y, z) for _, y, z in half]
        lid.rings("wood", [half, other], wood, smooth=False)
    lid.block("iron", (0.1, 0.03, 0.09), (0, -0.52, 0.02), tint=iron, bevel=0.01)
    rig.joint("lid", "box", (0, 0.25, 0.43), local=True)
    rig.detail("lid", lid, "lid")

    loot = Shape(3)
    loot.ball("gold", (0.36, 0.2, 0.12), (0, 0, 0.27), (0.8, 0.7, 0.6), sides=16)
    for index in range(46):
        a, far = index * 2.4, (index / 46) ** 0.5
        x, y = cos(a) * far * 0.34, sin(a) * far * 0.18
        turn = (0.7 * sin(index * 1.7), 0.7 * cos(index * 2.3), index)
        loot.lathe(
            "gold",
            [(0.034, -0.004), (0.037, 0), (0.034, 0.004)],
            10,
            (x, y, 0.39 - 0.1 * far * far),
            turn,
        )
    rig.joint("loot", "box", (0, 0, 0), local=True)
    rig.detail("loot", loot, "loot")

    mouth = Shape(4)
    for index in range(9):
        x = (index - 4) * 0.09
        mouth.tube(
            "bone",
            [(x, -0.24, 0), (x, -0.255, 0.13 if index % 2 else 0.09)],
            [0.028, 0.003],
            7,
        )
    rig.joint("teeth_low", "box", (0, 0, 0.42), local=True)
    rig.detail("teeth_low", mouth, "teeth_low")
    upper = Shape(5)
    for index in range(8):
        x = (index - 3.5) * 0.09
        upper.tube(
            "bone",
            [(x, -0.485, 0), (x, -0.495, -0.14 if index % 2 else -0.1)],
            [0.028, 0.003],
            7,
        )
    for side in (1, -1):
        upper.ball(
            "eye", 0.044, (side * 0.17, -0.466, 0.09), (1.0, 0.8, 0.45), sides=14
        )
        upper.ball("dark", (0.012, 0.012, 0.034), (side * 0.17, -0.502, 0.088), sides=8)
    rig.joint("teeth_high", "lid", (0, 0, 0), local=True)
    rig.detail("teeth_high", upper, "teeth_high")
    flesh, gum = (0.66, 0.20, 0.22), (0.48, 0.14, 0.17)
    joints: list[str] = []
    for index in range(5):
        joints.append(
            rig.joint(
                f"tongue_{index}",
                joints[-1] if joints else "box",
                (0, 0.05 - 0.12 * index, 0.36),
            )
        )
    tongue = rig.clay(0.008, bend=0.04)
    line = [
        (0, 0.1, 0.35),
        *((0, -0.01 - 0.12 * i, 0.36) for i in range(5)),
        (0, -0.55, 0.352),
    ]
    for out in (0.052, -0.052):
        shifted = [(out * (1 - 0.13 * i), y, z) for i, (_, y, z) in enumerate(line)]
        tongue.tube(
            [joints[0], *joints],
            shifted,
            [0.05, 0.048, 0.045, 0.041, 0.036, 0.03, 0.018],
            flesh,
            "wet",
            soft=0.03,
        )
    low = rig.clay(0.008, "teeth_low", share=0.7)
    low.tube(
        "teeth_low",
        [
            (-0.38, -0.2, -0.01),
            (-0.36, -0.235, -0.01),
            (0.36, -0.235, -0.01),
            (0.38, -0.2, -0.01),
        ],
        0.027,
        gum,
        "wet",
    )
    high = rig.clay(0.008, "teeth_high", share=0.7)
    high.tube(
        "teeth_high",
        [
            (-0.38, -0.44, 0.005),
            (-0.36, -0.478, 0.005),
            (0.36, -0.478, 0.005),
            (0.38, -0.44, 0.005),
        ],
        0.027,
        gum,
        "wet",
    )
    for index in range(9):
        low.ball(
            "teeth_low", 0.032, ((index - 4) * 0.09, -0.238, 0), gum, "wet", soft=0.015
        )
        if index < 8:
            high.ball(
                "teeth_high",
                0.032,
                ((index - 3.5) * 0.09, -0.482, 0),
                gum,
                "wet",
                soft=0.015,
            )
    for side in (1, -1):
        high.ball(
            "teeth_high",
            (0.062, 0.05, 0.06),
            (side * 0.17, -0.45, 0.085),
            gum,
            "wet",
            soft=0.03,
        )
        high.ball(
            "teeth_high",
            0.047,
            (side * 0.17, -0.468, 0.09),
            flesh,
            "wet",
            soft=0.008,
            cut=True,
        )
    rig.hurt_box("box", (0.88, 0.56, 0.44), (0, -0.01, 0.22))
    rig.hurt_box("lid", (0.88, 0.54, 0.25), (0, -0.25, 0.115), frame="lid")
    rig.hurt(
        "teeth_high",
        [(-0.17, -0.46, 0.09), (0.17, -0.46, 0.09)],
        0.05,
        "eyes",
        "teeth_high",
    )
    rig.hurt("tongue_2", [(0, 0.0, 0.36), (0, -0.2, 0.36)], 0.07, "tongue")
    rig.hurt("tongue_4", [(0, -0.3, 0.36), (0, -0.5, 0.355)], 0.055, "tongue")

    hidden = (0.001, 0.001, 0.001)

    def treasure() -> Pose:
        return {
            "teeth_low": (None, None, hidden),
            "teeth_high": (None, None, hidden),
            "tongue_0": (None, None, hidden),
        }

    def opened(t: float) -> Pose:
        up = ease(t / 0.8) + 0.06 * sin(pi * min(max((t - 0.75) / 0.25, 0), 1))
        return treasure() | {"lid": (None, (-1.75 * up, 0, 0))}

    def lick(t: float, out: float) -> Pose:
        return {
            f"tongue_{i}": (
                (0, 0, 0),
                (
                    (0.42 if i == 2 else 0.08) * out + 0.12 * swing(t, -i * 0.12),
                    0,
                    0.12 * swing(t, 0.2 - i * 0.1),
                ),
            )
            for i in range(5)
        }

    def wake(t: float) -> Pose:
        up = ease(t / 0.7)
        grown = (max(up, 0.001),) * 3
        pose = lick(0, up)
        pose["tongue_0"] = (None, pose["tongue_0"][1], grown)
        shake = 0.05 * swing(t, 0, 6) * (1 - t)
        pose |= {
            "box": (None, (0, shake, 0)),
            "lid": (None, (-0.75 * up, 0, 0)),
            "loot": (None, None, (1, 1, 1 - 0.75 * up)),
        }
        return pose | {
            "teeth_low": (None, None, grown),
            "teeth_high": (None, None, grown),
        }

    def bite(t: float) -> Pose:
        wide = ease(t / 0.4) * (1 - ease((t - 0.5) / 0.1))
        hop = sin(pi * min(max((t - 0.3) / 0.35, 0), 1))
        shut = ease((t - 0.5) / 0.1) * (1 - ease((t - 0.75) / 0.25))
        pose = lick(t, 1 - shut)
        pose |= {
            "lid": (None, (-0.75 - 0.55 * wide + 0.62 * shut, 0, 0)),
            "loot": (None, None, (1, 1, 0.25)),
        }
        return pose | {
            "box": ((0, -0.3 * hop, 0.22 * hop), (0.25 * wide - 0.15 * shut, 0, 0))
        }

    def die(t: float) -> Pose:
        slam = drop(t, 0.35, 0.6)
        pose = lick(t, 1)
        pose["lid"] = (None, (-0.75 - 0.9 * ease(t / 0.3) + 1.45 * slam, 0, 0))
        gone = (max(1 - slam, 0.001),) * 3
        for part in ("teeth_low", "teeth_high", "tongue_0"):
            pose[part] = (None, pose.get(part, (None, None))[1], gone)
        return pose

    rig.clip("closed", 0.1, lambda _: treasure())
    rig.clip("open", 0.7, opened)
    rig.clip("wake", 0.8, wake)
    rig.clip("bite", 0.9, bite)
    rig.clip("die", 0.9, die)
    rig.finish(4500)


ALL = {
    "rat": rat,
    "roach": roach,
    "worm": worm,
    "spider": spider,
    "bat": bat,
    "slime": slime,
    "skeleton": skeleton,
    "chest": chest,
}
