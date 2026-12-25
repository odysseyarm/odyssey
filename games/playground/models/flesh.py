"""Bodies that are sculpted from soft pieces, and the textures painted onto them.

A `Clay` is a distance field. Its pieces melt into each other, and the surface is cut from the
field. Weights, colors and fine detail all come from the same pieces.
"""

from collections.abc import Sequence
from dataclasses import dataclass
from math import tau
from typing import Any

import bpy
import numpy as np
from mathutils import Euler, Matrix, Vector

import surfaces
from kinds import Array, Point

NOISE = np.random.default_rng(7).random((64, 64, 64)).astype(np.float32)
AXES = np.eye(3, dtype=np.float32)


def grain(points: Array, size: float) -> Array:
    """Smooth random values from 0 to 1 that change over a distance of `size`."""
    at = points / size
    low = np.floor(at).astype(np.int32)
    part = at - low
    part = part * part * (3 - 2 * part)
    low &= 63
    high = (low + 1) & 63
    x, y, z = part.T

    def row(j: Array, k: Array) -> Array:
        first = NOISE[low[:, 0], j, k]
        return first + (NOISE[high[:, 0], j, k] - first) * x

    near = row(low[:, 1], low[:, 2]) * (1 - y) + row(high[:, 1], low[:, 2]) * y
    far = row(low[:, 1], high[:, 2]) * (1 - y) + row(high[:, 1], high[:, 2]) * y
    return near * (1 - z) + far * z


def strands(points: Array, flow: Array, size: float, long: float) -> Array:
    """Noise that is drawn out along `flow`, as hair is."""
    steps = np.linspace(-1, 1, 7)
    total = sum(grain(points + flow * (long * step), size) for step in steps)
    return np.clip((total / len(steps) - 0.5) * 2.6 + 0.5, 0, 1)


def ridge(value: Array, sharp: float = 2) -> Array:
    return 1 - np.abs(2 * value - 1) ** (1 / sharp)


def texture(
    kind: str, points: Array, flow: Array, along: Array
) -> tuple[Array, Array, Array]:
    """Height in meters, brightness, and roughness of a kind of surface."""
    fine = grain(points, 0.004)
    broad = grain(points, 0.045)
    if kind == "fur":
        hair = strands(points, flow, 0.0032, 0.014)
        lock = strands(points, flow, 0.011, 0.028)
        height = hair * 0.0012 + lock * 0.0035
        return (
            height,
            0.5 + 0.55 * hair + 0.35 * lock + 0.2 * (broad - 0.5),
            0.86 - 0.2 * hair,
        )
    if kind == "skin":
        fold = ridge(strands(points, flow, 0.009, 0.004))
        return (
            fold * 0.0007 + fine * 0.0003,
            0.86 + 0.18 * fold + 0.2 * (broad - 0.5),
            0.52 - 0.12 * fine,
        )
    if kind == "hide":
        crease = surfaces.smooth(0.55, 1, ridge(strands(points, flow, 0.05, 0.03), 1))
        wart = surfaces.smooth(0.7, 0.86, grain(points, 0.021))
        height = -crease * 0.003 + wart * 0.004 + grain(points, 0.008) * 0.0016
        light = 0.98 - 0.2 * crease + 0.55 * (grain(points, 0.12) - 0.5) + 0.14 * wart
        return height, light, 0.5 + 0.16 * crease + 0.1 * fine
    if kind == "scale":
        ring = np.abs(np.sin(along * tau / 0.011)) ** 0.5
        return ring * 0.0009 + fine * 0.0002, 0.72 + 0.32 * ring, 0.55 - 0.1 * ring
    if kind == "wet":
        pore = grain(points, 0.007) * grain(points, 0.016)
        spots = surfaces.smooth(
            0.45, 0.85, 0.6 * grain(points, 0.03) + 0.4 * grain(points, 0.009)
        )
        return pore * 0.002, 1.06 - 0.3 * spots - 0.2 * pore, 0.22 + 0.2 * fine
    if kind == "shell":
        cloud = grain(points, 0.02)
        line = strands(points, flow, 0.0045, 0.05)
        return line * 0.0005, 0.72 + 0.32 * cloud + 0.18 * line, 0.24 + 0.16 * cloud
    if kind == "bone":
        pit = surfaces.smooth(0.62, 0.8, grain(points, 0.006))
        crack = surfaces.smooth(0.93, 0.99, ridge(grain(points, 0.028), 1))
        stain = grain(points, 0.06)
        height = (
            -pit * 0.0009 - crack * 0.0012 + strands(points, flow, 0.004, 0.02) * 0.0005
        )
        return height, 0.72 + 0.4 * stain - 0.28 * pit - 0.42 * crack, 0.5 + 0.25 * fine
    if kind == "gel":
        cell = grain(points, 0.05)
        return grain(points, 0.03) * 0.002, 0.82 + 0.36 * cell, 0.07 + 0.08 * fine
    raise KeyError(kind)


@dataclass
class Piece:
    joint: str
    kind: str
    tint: Point
    soft: float
    cut: bool
    flow: np.ndarray
    ends: tuple[Array, Array]
    radii: Sequence[float]
    turn: np.ndarray | None = None
    start: float = 0.0
    ripple: tuple[float, int] = (0.0, 1)

    def reach(self) -> tuple[Array, Array]:
        """The corners of a box around the piece."""
        if self.turn is not None:
            wide = np.sqrt(((self.turn * np.asarray(self.radii)) ** 2).sum(1))
            return self.ends[0] - wide, self.ends[0] + wide
        wide = max(self.radii) + self.ripple[0]
        return np.minimum(*self.ends) - wide, np.maximum(*self.ends) + wide

    def distance(self, points: Array) -> Array:
        first = points - self.ends[0]
        if self.turn is not None:
            local = first @ self.turn
            radii = np.asarray(self.radii, np.float32)
            outer = np.linalg.norm(local / radii, axis=-1)
            inner = np.linalg.norm(local / radii**2, axis=-1)
            return outer * (outer - 1) / np.maximum(inner, 1e-6)
        line = self.ends[1] - self.ends[0]
        t = np.clip(first @ line / max(line @ line, 1e-12), 0, 1)
        away = np.linalg.norm(first - t[..., None] * line, axis=-1)
        swell = self.ripple[0] * (1 - np.cos(tau * self.ripple[1] * t)) / 2
        return away - swell - (self.radii[0] + (self.radii[1] - self.radii[0]) * t)

    def along(self, points: Array) -> Array:
        line = self.ends[1] - self.ends[0]
        t = np.clip((points - self.ends[0]) @ line / max(line @ line, 1e-12), 0, 1)
        return self.start + t * np.linalg.norm(line)


def join(field: Array, distance: Array, piece: Piece) -> Array:
    """Adds a piece to the field, or cuts it away, with a rounded seam."""
    soft = piece.soft
    if piece.cut:
        blend = np.maximum(soft - np.abs(field + distance), 0) / soft
        return np.maximum(field, -distance) + blend * blend * soft / 4
    blend = np.maximum(soft - np.abs(field - distance), 0) / soft
    return np.minimum(field, distance) - blend * blend * soft / 4


class Clay:
    """Soft pieces that make one closed surface. `frame` is where their points are measured from."""

    def __init__(
        self,
        voxel: float,
        frame: Matrix | None = None,
        share: float = 1.0,
        bend: float = 0.018,
        spread: float = 0.01,
        tufts: int = 0,
    ) -> None:
        self.voxel, self.share, self.bend, self.spread = voxel, share, bend, spread
        self.frame = frame or Matrix.Identity(4)
        self.tufts = tufts
        self.pieces: list[Piece] = []

    def tube(
        self,
        joint: str | Sequence[str],
        points: Sequence[Point],
        radii: float | Sequence[float],
        tint: Point | Sequence[Point],
        kind: str = "fur",
        soft: float = 0.02,
        ripple: tuple[float, int] = (0.0, 1),
    ) -> None:
        """A round body along `points`. `joint` is one name, or one for each stretch.

        `ripple` gives the height of the rings around each stretch, and their number.
        """
        spots = [np.array(self.frame @ Vector(p), np.float32) for p in points]
        sizes = [radii] * len(points) if isinstance(radii, (int, float)) else radii
        start = 0.0
        for index, ends in enumerate(zip(spots, spots[1:])):
            long = float(np.linalg.norm(ends[1] - ends[0]))
            flow = (ends[1] - ends[0]) / max(long, 1e-6)
            name = joint if isinstance(joint, str) else joint[index]
            shades: Any = tint if isinstance(tint, list) else [tint] * len(points)
            self.pieces.append(
                Piece(
                    name,
                    kind,
                    shades[index],
                    soft,
                    False,
                    flow,
                    ends,
                    sizes[index : index + 2],
                    start=start,
                    ripple=ripple,
                )
            )
            start += long

    def ball(
        self,
        joint: str,
        radius: float | Point,
        at: Point,
        tint: Point,
        kind: str = "fur",
        turn: Point = (0, 0, 0),
        soft: float = 0.02,
        cut: bool = False,
    ) -> None:
        radii = (radius,) * 3 if isinstance(radius, (int, float)) else radius
        spin = np.array(self.frame.to_3x3() @ Euler(turn).to_matrix(), np.float32)
        spot = np.array(self.frame @ Vector(at), np.float32)
        toward = np.array(self.frame.to_3x3() @ Vector((0, 1, 0)), np.float32)
        self.pieces.append(
            Piece(joint, kind, tint, soft, cut, toward, (spot, spot), radii, spin)
        )

    def field(self, points: Array) -> Array:
        total = np.full(points.shape[:-1], 10, np.float32)
        for piece in self.pieces:
            total = join(total, piece.distance(points), piece)
        return total

    def normals(self, points: Array) -> Array:
        step = self.voxel * 0.5
        slope = np.stack(
            [
                self.field(points + a * step) - self.field(points - a * step)
                for a in AXES
            ],
            -1,
        )
        return slope / np.maximum(np.linalg.norm(slope, axis=-1, keepdims=True), 1e-9)

    def settle(self, points: Array) -> Array:
        """Moves points that are near the surface onto it."""
        for _ in range(2):
            points = points - self.normals(points) * self.field(points)[:, None]
        return points

    def surface(self) -> tuple[Array, Array]:
        """Corners and quads where the field changes its sign."""
        solid = [piece.reach() for piece in self.pieces if not piece.cut]
        low = np.min([a for a, _ in solid], 0) - 3 * self.voxel
        high = np.max([b for _, b in solid], 0) + 3 * self.voxel
        size = np.ceil((high - low) / self.voxel).astype(int) + 1
        grid = np.stack(np.meshgrid(*(np.arange(n) for n in size), indexing="ij"), -1)
        grid = (low + grid * self.voxel).astype(np.float32)
        field = np.full(size, 10, np.float32)
        for piece in self.pieces:
            a, b = piece.reach()
            pad = piece.soft + 2 * self.voxel
            first = np.maximum(np.floor((a - pad - low) / self.voxel).astype(int), 0)
            last = np.ceil((b + pad - low) / self.voxel).astype(int) + 1
            box = tuple(slice(i, max(j, 0)) for i, j in zip(first, last))
            field[box] = join(field[box], piece.distance(grid[box]), piece)

        inside = field < 0
        corners = [np.array([i, j, k]) for i in (0, 1) for j in (0, 1) for k in (0, 1)]

        def shifted(values: Array, by: Sequence[int]) -> Array:
            return values[tuple(slice(o, n - 1 + o) for o, n in zip(by, size))]

        count = sum(shifted(inside, corner).astype(np.int8) for corner in corners)
        cells = np.argwhere((count > 0) & (count < 8))
        index = np.full(size - 1, -1, np.int64)
        index[tuple(cells.T)] = np.arange(len(cells))
        total, hits = np.zeros((len(cells), 3)), np.zeros(len(cells))
        for a in corners:
            for axis in range(3):
                if a[axis]:
                    continue
                b = a + AXES[axis].astype(int)
                first, last = field[tuple((cells + a).T)], field[tuple((cells + b).T)]
                crossing = (first < 0) != (last < 0)
                t = np.where(crossing, first / np.where(crossing, first - last, 1), 0)
                total += np.where(crossing[:, None], a + t[:, None] * AXES[axis], 0)
                hits += crossing
        verts = low + (cells + total / hits[:, None]) * self.voxel
        quads = []
        for axis in range(3):
            u, v = AXES[(axis + 1) % 3].astype(int), AXES[(axis + 2) % 3].astype(int)
            step = AXES[axis].astype(int)
            here = inside[tuple(slice(0, n - s) for n, s in zip(size, step))]
            there = inside[tuple(slice(s, n) for n, s in zip(size, step))]
            edge = np.argwhere(here != there)
            leaving = here[tuple(edge.T)]
            ring = np.stack(
                [index[tuple((edge - o).T)] for o in (0 * u, u, u + v, v)], 1
            )
            quads.append(np.where(leaving[:, None], ring, ring[:, ::-1]))
        return verts.astype(np.float32), np.concatenate(quads)

    def shares(self, points: Array, width: float) -> Array:
        """How much each piece has to say about each point."""
        near = []
        for piece in self.pieces:
            distance = piece.distance(points)
            near.append(
                np.exp(
                    -(np.abs(distance) if piece.cut else np.maximum(distance, 0))
                    / width
                )
            )
        near = np.stack(near, 1)
        return near / np.maximum(near.sum(1, keepdims=True), 1e-20)

    def weights(self, points: Array) -> tuple[list[str], Array]:
        """The share of each joint, for at most four joints."""
        names = list(
            dict.fromkeys(piece.joint for piece in self.pieces if not piece.cut)
        )
        share = self.shares(points, self.bend)
        total = np.zeros((len(points), len(names)), np.float32)
        for column, piece in enumerate(self.pieces):
            if not piece.cut:
                total[:, names.index(piece.joint)] += share[:, column]
        if len(names) > 4:
            total[total < np.sort(total, 1)[:, -4:-3]] = 0
        total[total < 0.03] = 0
        return names, total / np.maximum(total.sum(1, keepdims=True), 1e-9)

    def paint(self, points: Array, normals: Array) -> tuple[Array, Array, Array]:
        """Color, height, and roughness."""
        share = self.shares(points, self.spread)
        flow = share @ np.stack([piece.flow for piece in self.pieces])
        flow -= normals * (flow * normals).sum(1, keepdims=True)
        flow /= np.maximum(np.linalg.norm(flow, axis=1, keepdims=True), 1e-6)
        along = np.zeros(len(points), np.float32)
        nearest = share.argmax(1)
        for column, piece in enumerate(self.pieces):
            mine = nearest == column
            if piece.kind == "scale" and mine.any():
                along[mine] = piece.along(points[mine])
        color = share @ np.array([piece.tint for piece in self.pieces], np.float32)
        height, light, rough = (np.zeros(len(points), np.float32) for _ in range(3))
        for kind in dict.fromkeys(piece.kind for piece in self.pieces):
            amount = share[:, [piece.kind == kind for piece in self.pieces]].sum(1)
            used = amount > 0.01
            made = texture(kind, points[used], flow[used], along[used])
            for store, value in zip((height, light, rough), made):
                store[used] += amount[used] * value
        shadow = np.zeros(len(points), np.float32)
        for part in (2, 5, 11):
            step = part * self.voxel
            shadow += np.clip(1 - self.field(points + normals * step) / step, 0, 1) / 3
        light = light * (1 - 0.6 * shadow)
        return color * light[:, None], height, rough


def spread_out(maps: Array, known: Array) -> Array:
    """Copies colors past the edges of the islands, so that no seam shows."""
    for _ in range(8):
        total, count = np.zeros_like(maps), np.zeros(known.shape, np.float32)
        for axis in (0, 1):
            for by in (1, -1):
                near = np.roll(known, by, axis)
                total += np.where(near[..., None], np.roll(maps, by, axis), 0)
                count += near
        fresh = ~known & (count > 0)
        maps[fresh] = total[fresh] / count[fresh][:, None]
        known = known | fresh
    return maps


def slope(height: Array, spots: Array, known: Array, axis: int) -> Array:
    """Change of height per meter along one axis of the texture."""
    step = np.linalg.norm(np.roll(spots, -1, axis) - spots, axis=-1)
    usual = np.median(step[known & np.roll(known, -1, axis)])
    good = known & np.roll(known, -1, axis) & (step < 4 * usual) & (step > 0)
    ahead = np.where(
        good, (np.roll(height, -1, axis) - height) / np.where(good, step, 1), 0
    )
    behind, had = np.roll(ahead, 1, axis), np.roll(good, 1, axis)
    return (ahead + behind) / np.maximum(good.astype(int) + had, 1)


def sculpt(
    name: str, clays: Sequence[Clay], triangles: int, size: int = 1024
) -> tuple[bpy.types.Object, dict[str, tuple[Array, Array]], list[Any]]:
    """Turns clays into one object with its own textures. Returns it, and its weights per joint."""
    parts = []
    for clay in clays:
        verts, quads = clay.surface()
        mesh = bpy.data.meshes.new("rough")
        mesh.from_pydata(clay.settle(verts).tolist(), [], quads.tolist())
        parts.append((clay, mesh))
    whole = sum(len(mesh.polygons) * 2 * clay.share for clay, mesh in parts)
    corners, faces, group, normals = [], [], [], []
    joints: dict[str, list[tuple[Array, Array]]] = {}
    offset = 0
    for number, (clay, mesh) in enumerate(parts):
        thing = bpy.data.objects.new("rough", mesh)
        bpy.context.scene.collection.objects.link(thing)
        fewer = thing.modifiers.new("fewer", "DECIMATE")
        fewer.ratio = min(triangles * clay.share / whole, 1)
        done = thing.evaluated_get(bpy.context.evaluated_depsgraph_get()).to_mesh()
        done.calc_loop_triangles()
        verts = np.zeros(len(done.vertices) * 3, np.float32)
        done.vertices.foreach_get("co", verts)
        tris = np.zeros(len(done.loop_triangles) * 3, np.int32)
        done.loop_triangles.foreach_get("vertices", tris)
        verts, tris = clay.settle(verts.reshape(-1, 3)), tris.reshape(-1, 3)
        bpy.data.objects.remove(thing)
        bpy.data.meshes.remove(mesh)
        names, weights = clay.weights(verts)
        for column, joint in enumerate(names):
            used = np.flatnonzero(weights[:, column])
            joints.setdefault(joint, []).append((used + offset, weights[used, column]))
        corners.append(verts)
        normals.append(clay.normals(verts))
        faces.append(tris + offset)
        group.append(np.full(len(tris), number))
        offset += len(verts)
    corners, faces, group, normals = map(
        np.concatenate, (corners, faces, group, normals)
    )

    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata(corners.tolist(), [], faces.tolist())
    mesh.shade_smooth()
    thing = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(thing)
    bpy.context.view_layer.objects.active = thing
    mesh.uv_layers.new(name="UVMap")
    bpy.ops.object.mode_set(mode="EDIT")
    bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.smart_project(angle_limit=1.15, island_margin=0.003)
    bpy.ops.object.mode_set(mode="OBJECT")
    uv = np.zeros(len(mesh.loops) * 2, np.float32)
    mesh.uv_layers[0].uv.foreach_get("vector", uv)
    uv = uv.reshape(-1, 3, 2)

    spots, upright = (
        np.zeros((size, size, 3), np.float32),
        np.zeros((size, size, 3), np.float32),
    )
    owner = np.full((size, size), -1)
    for number, corner in enumerate(uv * size - 0.5):
        low = np.maximum(np.floor(corner.min(0)).astype(int), 0)
        high = np.minimum(np.ceil(corner.max(0)).astype(int) + 1, size)
        x, y = np.meshgrid(np.arange(low[0], high[0]), np.arange(low[1], high[1]))
        a, b = corner[1] - corner[0], corner[2] - corner[0]
        area = a[0] * b[1] - a[1] * b[0]
        if abs(area) < 1e-9:
            continue
        dx, dy = x - corner[0, 0], y - corner[0, 1]
        s, t = (dx * b[1] - dy * b[0]) / area, (a[0] * dy - a[1] * dx) / area
        hit = (s > -0.02) & (t > -0.02) & (s + t < 1.02)
        share = np.stack([1 - s - t, s, t], -1)[hit]
        spots[y[hit], x[hit]] = share @ corners[faces[number]]
        upright[y[hit], x[hit]] = share @ normals[faces[number]]
        owner[y[hit], x[hit]] = group[number]
    known = owner >= 0
    upright[known] /= np.maximum(
        np.linalg.norm(upright[known], axis=-1, keepdims=True), 1e-6
    )
    maps = np.zeros((size, size, 5), np.float32)
    for number, clay in enumerate(clays):
        mine = owner == number
        if mine.any():
            color, height, rough = clay.paint(spots[mine], upright[mine])
            maps[mine] = np.column_stack([color, height, rough])
    lean = [slope(maps[..., 3], spots, known, axis) for axis in (1, 0)]
    bump = np.stack([-lean[0], -lean[1], np.ones((size, size))], -1)
    bump /= np.linalg.norm(bump, axis=-1, keepdims=True)
    maps = spread_out(np.concatenate([maps, bump], -1), known)
    maps[..., 5:][maps[..., 7] == 0] = (0, 0, 1)

    rough = maps[::2, ::2, 4]
    mesh.materials.append(
        surfaces.painted_on(name, maps[..., :3], rough, 0 * rough, maps[..., 5:])
    )
    mesh.normals_split_custom_set_from_vertices(normals.tolist())
    shares = {
        joint: tuple(map(np.concatenate, zip(*found)))
        for joint, found in joints.items()
    }
    hair = [
        tufted(clay, corners, faces[group == n], normals, uv[group == n])
        for n, clay in enumerate(clays)
        if clay.tufts
    ]
    return thing, shares, hair


def tufted(
    clay: Clay, corners: Array, faces: Array, normals: Array, uv: Array
) -> tuple[Any, ...]:
    """Short locks that stand out from the fur and break up its outline."""
    random = np.random.default_rng(len(corners))
    a, b, c = (corners[faces[:, i]] for i in range(3))
    area = np.linalg.norm(np.cross(b - a, c - a), axis=1)
    middle = (a + b + c) / 3
    share = clay.shares(middle, clay.spread)
    furry = share[:, [piece.kind == "fur" for piece in clay.pieces]].sum(1)
    chance = area * (furry > 0.8)
    picked = random.choice(len(faces), clay.tufts, p=chance / chance.sum())
    mix = random.dirichlet((1, 1, 1), clay.tufts).astype(np.float32)
    spots = (corners[faces[picked]] * mix[..., None]).sum(1)
    up = (normals[faces[picked]] * mix[..., None]).sum(1)
    up /= np.linalg.norm(up, axis=1, keepdims=True)
    flow = clay.shares(spots, clay.spread) @ np.stack(
        [piece.flow for piece in clay.pieces]
    )
    flow -= up * (flow * up).sum(1, keepdims=True)
    flow /= np.maximum(np.linalg.norm(flow, axis=1, keepdims=True), 1e-6)
    side = np.cross(up, flow)
    long = random.uniform(1.6, 3.6, clay.tufts)[:, None] * clay.voxel
    wide = long * 0.2
    lift = random.uniform(0.18, 0.5, clay.tufts)[:, None]
    tip = spots + flow * long + up * long * lift
    root = spots - up * wide
    ring = np.stack([root + side * wide, root - side * wide, spots + up * wide, tip], 1)
    faces = np.array([[0, 2, 3], [2, 1, 3]]) + np.arange(clay.tufts)[:, None, None] * 4
    names, weights = clay.weights(spots)
    at = (uv[picked] * mix[..., None]).sum(1)
    return (
        ring.reshape(-1, 3),
        faces.reshape(-1, 3),
        np.repeat(up, 4, 0),
        np.repeat(at, 4, 0),
        names,
        np.repeat(weights, 4, 0),
    )


def prop(name: str, clay: Clay, triangles: int, size: int = 512) -> bpy.types.Object:
    """A sculpted object for a kit. It has no joints."""
    return sculpt(name, [clay], triangles, size)[0]
