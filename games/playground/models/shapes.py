"""Shapes, moving parts and export.

Blender's axes apply: +Z is up, and -Y is toward the player. In the game that is +Y up and +Z
toward the player.
"""

import random
from math import cos, pi, sin, tau
from pathlib import Path

import bmesh
import bpy
import flesh
import numpy as np
import surfaces
from mathutils import Euler, Matrix, Quaternion, Vector

RATE = 24


def srgb(color):
    return tuple(
        c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in color
    )


def place(at=(0, 0, 0), turn=(0, 0, 0), scale=(1, 1, 1)):
    return Matrix.LocRotScale(Vector(at), Euler(turn), Vector(scale))


class Shape:
    """One mesh, built from pieces. Each piece has a material and a tint."""

    def __init__(self, seed=0):
        self.mesh = bmesh.new()
        self.uv = self.mesh.loops.layers.uv.new("UVMap")
        self.color = self.mesh.loops.layers.float_color.new("Color")
        self.skins = []
        self.random = random.Random(seed)

    def finish(self, faces, skin, tint, smooth, uv=None, along=2):
        """Dresses new faces. Without `uv`, the texture is projected from the nearest axis.

        The grain of wood follows the axis `along`.
        """
        if skin not in self.skins:
            self.skins.append(skin)
        tile = surfaces.TILE.get(skin, 1)
        offset = (self.random.random(), self.random.random())
        color = (*srgb(tint), 1)
        for face in faces:
            face.material_index = self.skins.index(skin)
            face.smooth = smooth
            face.normal_update()
            normal = max(range(3), key=lambda i: abs(face.normal[i]))
            across, up = (axis for axis in range(3) if axis != normal)
            if across == along:
                across, up = up, across
            for loop in face.loops:
                loop[self.color] = color
                if uv:
                    loop[self.uv].uv = uv[loop.vert]
                    continue
                at = loop.vert.co
                loop[self.uv].uv = (
                    at[across] / tile + offset[0],
                    at[up] / tile + offset[1],
                )

    def block(
        self,
        skin,
        size,
        at=(0, 0, 0),
        turn=(0, 0, 0),
        tint=(1, 1, 1),
        bevel=0.015,
        wear=0,
        along=2,
    ):
        """A box with cut edges, given its center and full size. `wear` moves its corners."""
        before = set(self.mesh.faces)
        made = bmesh.ops.create_cube(self.mesh, size=1)
        corners = made["verts"]
        for vert in corners:
            vert.co = Vector(c * s for c, s in zip(vert.co, size))
            vert.co += Vector(self.random.uniform(-wear, wear) for _ in range(3))
        if bevel:
            edges = {edge for vert in corners for edge in vert.link_edges}
            bmesh.ops.bevel(
                self.mesh,
                geom=list(edges),
                offset=min(bevel, min(size) * 0.45),
                segments=1,
                affect="EDGES",
            )
        if skin == "slab" and bevel > 0.015:
            for _ in range(self.random.randint(1, 3)):
                self.chip(before, size)
        faces = [face for face in self.mesh.faces if face not in before]
        self.finish(faces, skin, tint, True, along=along)
        self.move(faces, place(at, turn))
        return faces

    def chip(self, before, size):
        """Breaks a corner or an edge off the newest block."""
        way = Vector(self.random.choice((-1, 1)) for _ in range(3))
        corner = Vector(w * s / 2 for w, s in zip(way, size))
        lean = Vector(w * self.random.uniform(0.15, 1) for w in way).normalized()
        deep = min(size) * self.random.uniform(0.12, 0.34)
        faces = [face for face in self.mesh.faces if face not in before]
        parts = {part for face in faces for part in (*face.verts, *face.edges)}
        cut = bmesh.ops.bisect_plane(
            self.mesh,
            geom=[*parts, *faces],
            plane_co=corner - lean * deep,
            plane_no=lean,
            clear_outer=True,
        )
        edges = [
            part for part in cut["geom_cut"] if isinstance(part, bmesh.types.BMEdge)
        ]
        if edges:
            bmesh.ops.edgeloop_fill(self.mesh, edges=edges)
            bmesh.ops.recalc_face_normals(
                self.mesh,
                faces=[face for face in self.mesh.faces if face not in before],
            )

    def move(self, faces, matrix):
        verts = {vert for face in faces for vert in face.verts}
        bmesh.ops.transform(self.mesh, matrix=matrix, verts=list(verts))

    def rings(self, skin, rings, tint=(1, 1, 1), caps=True, smooth=True, around=1):
        """Joins rings of points, listed counterclockwise as seen from the last ring."""
        made = [[self.mesh.verts.new(point) for point in ring] for ring in rings]
        uv, faces, along = {}, [], 0
        count = len(made[0])
        for index, ring in enumerate(made):
            if index:
                along += (ring[0].co - made[index - 1][0].co).length
            for step, vert in enumerate(ring):
                # Mirrored, so that a texture has no seam where the ring closes.
                uv[vert] = (around * (1 - abs(1 - 2 * step / count)), along)
        for low, high in zip(made, made[1:]):
            for step in range(count):
                after = (step + 1) % count
                faces.append(
                    self.mesh.faces.new(
                        (low[step], low[after], high[after], high[step])
                    )
                )
        if caps:
            faces.append(self.mesh.faces.new(made[0][::-1]))
            faces.append(self.mesh.faces.new(made[-1]))
            bmesh.ops.recalc_face_normals(self.mesh, faces=faces)
        tile = surfaces.TILE.get(skin, 1)
        uv = {vert: (u / tile, v / tile) for vert, (u, v) in uv.items()}
        self.finish(faces, skin, tint, smooth, uv)
        return faces

    def tube(self, skin, points, radii, sides=10, tint=(1, 1, 1), caps=True, flat=1):
        """A round body along `points`. A radius is a number or (across, up)."""
        points = [Vector(p) for p in points]
        rings = []
        side = None
        for index, point in enumerate(points):
            ahead = points[min(index + 1, len(points) - 1)] - points[max(index - 1, 0)]
            ahead.normalize()
            if side is None:
                guide = Vector((0, 0, 1)) if abs(ahead.z) < 0.9 else Vector((0, 1, 0))
                side = ahead.cross(guide)
            side = (side - ahead * side.dot(ahead)).normalized()
            up = side.cross(ahead)
            radius = radii[index] if isinstance(radii, (list, tuple)) else radii
            wide, tall = (
                radius if isinstance(radius, (list, tuple)) else (radius, radius * flat)
            )
            rings.append(
                [
                    point
                    + side * (wide * cos(tau * step / sides))
                    - up * (tall * sin(tau * step / sides))
                    for step in range(sides)
                ]
            )
        widest = max(
            r[0] if isinstance(r, (list, tuple)) else r for r in _listed(radii)
        )
        return self.rings(skin, rings, tint, caps, around=pi * widest)

    def lathe(
        self,
        skin,
        profile,
        sides=16,
        at=(0, 0, 0),
        turn=(0, 0, 0),
        tint=(1, 1, 1),
        caps=True,
    ):
        """A turned shape. `profile` lists (radius, height) from the bottom up."""
        rings = [
            [
                (r * cos(tau * s / sides), r * sin(tau * s / sides), z)
                for s in range(sides)
            ]
            for r, z in profile
        ]
        widest = max(r for r, _ in profile)
        faces = self.rings(skin, rings, tint, caps, around=pi * widest)
        self.move(faces, place(at, turn))
        return faces

    def ball(
        self, skin, radius, at=(0, 0, 0), tint=(1, 1, 1), turn=(0, 0, 0), sides=12
    ):
        """A ball, or an egg when `radius` is given for each axis."""
        size = radius if isinstance(radius, (list, tuple)) else (radius,) * 3
        steps = max(sides // 2, 4)
        profile = [(sin(pi * s / steps), -cos(pi * s / steps)) for s in range(1, steps)]
        profile = [(0.02, -1), *profile, (0.02, 1)]
        faces = self.lathe(skin, profile, sides, tint=tint)
        self.move(faces, place(at, turn, size))
        return faces

    def cloth(self, skin, grid, tint=(1, 1, 1), thick=0.002):
        """A thin sheet through rows of points. It has two sides, so that it is never see-through."""
        for sign in (1, -1):
            rows = [[self.mesh.verts.new(point) for point in row] for row in grid]
            uv = {
                v: (
                    v.co.x / surfaces.TILE.get(skin, 1),
                    (v.co.y + v.co.z) / surfaces.TILE.get(skin, 1),
                )
                for row in rows
                for v in row
            }
            faces = []
            for low, high in zip(rows, rows[1:]):
                for a, b, c, d in zip(low, low[1:], high[1:], high):
                    corners = [a, b, c, d]
                    if (a.co - b.co).length < 1e-6:
                        corners = [a, c, d]
                    faces.append(self.mesh.faces.new(corners[::sign]))
            for row in rows:
                for vert in row:
                    vert.normal_update()
            moves = {vert: vert.normal * thick / 2 for row in rows for vert in row}
            for vert, move in moves.items():
                vert.co += move
            self.finish(faces, skin, tint, True, uv)

    def object(self, name, sharp=0.9):
        """The finished object. Edges that turn more than `sharp` radians stay crisp."""
        for edge in self.mesh.edges:
            if len(edge.link_faces) == 2 and edge.calc_face_angle(0) > sharp:
                edge.smooth = False
        mesh = bpy.data.meshes.new(name)
        self.mesh.to_mesh(mesh)
        self.mesh.free()
        for skin in self.skins:
            mesh.materials.append(surfaces.material(skin))
        mesh.color_attributes.render_color_index = 0
        thing = bpy.data.objects.new(name, mesh)
        bpy.context.scene.collection.objects.link(thing)
        # Keeps the faces of a cut-edged block flat and shades only its edges.
        weight = thing.modifiers.new("weight", "WEIGHTED_NORMAL")
        weight.keep_sharp = True
        return thing


def _listed(value):
    return value if isinstance(value, (list, tuple)) else [value]


class Rig:
    """The joints of a creature, what hangs on them, its clips, and its hurtboxes.

    Points are measured in the model, except where a joint is given as the frame. Turning a joint
    turns everything that hangs on it.
    """

    def __init__(self, name):
        self.name = name
        self.rest = {}
        self.parents = {}
        self.clips = []
        self.clays = []
        self.details = []
        self.boxes = []

    def joint(self, name, parent=None, at=(0, 0, 0), turn=(0, 0, 0), local=False):
        """Adds a joint. With `local`, its place is measured from its parent."""
        at = place(at, turn)
        self.rest[name] = self.rest[parent] @ at if local and parent else at
        self.parents[name] = parent
        return name

    def clay(self, voxel, frame=None, **options):
        made = flesh.Clay(voxel, self.rest[frame] if frame else None, **options)
        self.clays.append(made)
        return made

    def detail(self, joint, shape, frame=None, weigh=None):
        """A piece with its own material, such as an eye or a claw. It follows its joint.

        `weigh` gives the share of each joint at a point, for a piece that bends.
        """
        thing = shape.object(f"{joint}_detail")
        if frame:
            thing.data.transform(self.rest[frame])
        for vert in thing.data.vertices:
            for name, share in (weigh(vert.co) if weigh else {joint: 1}).items():
                group = thing.vertex_groups.get(name) or thing.vertex_groups.new(
                    name=name
                )
                group.add([vert.index], share, "REPLACE")
        self.details.append(thing)

    def hurt(self, joint, points, radius, part=None, frame=None):
        """An invisible capsule that shots hit. `radius` gives one size, or one for each axis."""
        spots = [Vector(p) for p in points]
        middle = sum(spots, Vector()) / len(spots)
        line = spots[-1] - spots[0]
        turn = line.to_track_quat("Z", "Y") if line.length else Quaternion()
        size, half = (1, 1, 1), line.length / 2
        if isinstance(radius, (list, tuple)):
            size, radius, half = radius, 1.0, 0.0
        facts = {"shape": "capsule", "radius": radius, "half": half}
        self._box(
            joint, Matrix.LocRotScale(middle, turn, Vector(size)), part, facts, frame
        )

    def hurt_box(self, joint, size, at, part=None, turn=(0, 0, 0), frame=None):
        half = tuple(s / 2 for s in size)
        self._box(joint, place(at, turn, half), part, {"shape": "box"}, frame)

    def _box(self, joint, at, part, facts, frame):
        at = self.rest[frame] @ at if frame else at
        self.boxes.append((joint, at, {"hurtbox": part or joint} | facts))

    def clip(self, name, seconds, pose):
        """Records `pose(t)`, for t from 0 to 1. It gives (move, turn, scale) for each joint."""
        frames = max(round(seconds * RATE), 1)
        self.clips.append((name, [pose(frame / frames) for frame in range(frames + 1)]))

    def finish(self, triangles, size=1024):
        """Builds the skeleton, the skin, the hurtboxes and the clips."""
        scene = bpy.context.scene
        frame = bpy.data.objects.new("armature", bpy.data.armatures.new("armature"))
        scene.collection.objects.link(frame)
        bpy.context.view_layer.objects.active = frame
        bpy.ops.object.mode_set(mode="EDIT")
        for name, rest in self.rest.items():
            bone = frame.data.edit_bones.new(name)
            bone.length = 0.05
            bone.matrix = rest
            if self.parents[name]:
                bone.parent = frame.data.edit_bones[self.parents[name]]
        bpy.ops.object.mode_set(mode="OBJECT")
        if self.clays:
            self._skin(frame, triangles, size)
        if self.details:
            whole = self.details[0]
            if len(self.details) > 1:
                with bpy.context.temp_override(
                    active_object=whole, selected_editable_objects=self.details
                ):
                    bpy.ops.object.join()
            whole.name = whole.data.name = "details"
            self._bind(frame, whole)
        for index, (joint, at, facts) in enumerate(self.boxes):
            node = bpy.data.objects.new(f"hurtbox_{index}", None)
            scene.collection.objects.link(node)
            node.parent, node.parent_type, node.parent_bone = frame, "BONE", joint
            for key, value in facts.items():
                node[key] = value
            bpy.context.view_layer.update()
            node.matrix_world = at
        self._animate(frame)
        return frame

    def _bind(self, frame, thing):
        thing.parent = frame
        thing.modifiers.new("armature", "ARMATURE").object = frame

    def _skin(self, frame, triangles, size):
        thing, joints, hair = flesh.sculpt(self.name, self.clays, triangles, size)
        for joint, (verts, weights) in joints.items():
            group = thing.vertex_groups.new(name=joint)
            for vert, weight in zip(verts.tolist(), weights.tolist()):
                group.add([vert], weight, "REPLACE")
        self._bind(frame, thing)
        for spots, faces, normals, uv, names, weights in hair:
            mesh = bpy.data.meshes.new("hair")
            mesh.from_pydata(spots.tolist(), [], faces.tolist())
            mesh.uv_layers.new(name="UVMap").uv.foreach_set(
                "vector", uv[faces.ravel()].ravel()
            )
            mesh.materials.append(thing.data.materials[0])
            mesh.shade_smooth()
            mesh.normals_split_custom_set_from_vertices(normals.tolist())
            lock = bpy.data.objects.new("hair", mesh)
            bpy.context.scene.collection.objects.link(lock)
            for column, joint in enumerate(names):
                group = lock.vertex_groups.new(name=joint)
                for vert in np.flatnonzero(weights[:, column]).tolist():
                    group.add([vert], float(weights[vert, column]), "REPLACE")
            self._bind(frame, lock)

    def _animate(self, frame):
        # Every clip keys every joint that any clip moves, so that no pose leaks into the next.
        moved = {
            joint: None for _, poses in self.clips for pose in poses for joint in pose
        }
        data = frame.animation_data_create()

        def stand(joint, pose):
            shift, spin, scale = (*pose.get(joint, ()), *(None,) * 3)[:3]
            bone, parent = frame.pose.bones[joint], self.parents[joint]
            rest = self.rest[joint].to_3x3()
            around = self.rest[parent].to_3x3() if parent else Matrix.Identity(3)
            bone.location = rest.inverted() @ around @ Vector(shift or (0, 0, 0))
            turn = Euler(spin or (0, 0, 0)).to_quaternion()
            turn.make_compatible(bone.rotation_quaternion)
            bone.rotation_quaternion = turn
            bone.scale = scale or (1, 1, 1)
            return bone

        for name, poses in self.clips:
            data.action = bpy.data.actions.new(name)
            for number, pose in enumerate(poses):
                for joint in moved:
                    bone = stand(joint, pose)
                    for path in ("location", "rotation_quaternion", "scale"):
                        bone.keyframe_insert(path, frame=number)
            track = data.nla_tracks.new()
            track.name = name
            track.strips.new(name, 0, data.action)
            track.mute = True
            data.action = None
        # Without a clip, the model stands as in the first frame of its first clip.
        for joint in moved:
            stand(joint, self.clips[0][1][0])


def start(name):
    """Opens an empty file whose only scene is `name`."""
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.context.scene.name = name
    bpy.context.scene.render.fps = RATE
    return bpy.context.scene


def scene(name):
    """Opens a new scene in the same file. Each one is a separate piece of a kit."""
    made = bpy.data.scenes.new(name)
    bpy.context.window.scene = made
    return made


def triangles():
    count = 0
    for thing in bpy.data.objects:
        if thing.type == "MESH":
            thing.data.calc_loop_triangles()
            count += len(thing.data.loop_triangles)
    return count


def export(path: Path):
    bpy.ops.export_scene.gltf(
        filepath=str(path),
        export_format="GLB",
        use_active_scene=False,
        export_apply=True,
        export_image_format="JPEG",
        export_image_quality=88,
        export_vertex_color="ACTIVE",
        export_all_vertex_colors=False,
        export_active_vertex_color_when_no_material=True,
        export_animation_mode="NLA_TRACKS",
        export_optimize_animation_keep_anim_object=True,
        export_rest_position_armature=False,
        export_extras=True,
        export_cameras=False,
        export_lights=False,
    )
    print(f"{path.name}: {triangles()} triangles, {path.stat().st_size / 1e6:.1f} MB")
