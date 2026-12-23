"""Tileable textures and the materials that use them. Lengths are in meters."""

from functools import cache

import bpy
import numpy as np

# Size in meters that one repeat of each texture covers.
TILE = {
    "brick": 1.6,
    "stone": 2.4,
    "slab": 1.2,
    "wood": 1.0,
    "iron": 1.0,
    "fur": 0.25,
    "water": 2.0,
    "web": 0.3,
}


def noise(size, seed, slope=1.6, low=1, stretch=(1, 1)):
    """Fractal noise from 0 to 1 that repeats at the edges. `low` is the fewest waves per side."""
    white = np.random.default_rng(seed).standard_normal((size, size))
    fy = np.fft.fftfreq(size, 1 / size)[:, None] * stretch[1]
    fx = np.fft.rfftfreq(size, 1 / size)[None, :] * stretch[0]
    reach = np.hypot(fx, fy)
    gain = np.where(reach >= low, np.maximum(reach, 1e-9) ** -slope, 0)
    wave = np.fft.irfft2(np.fft.rfft2(white) * gain, s=(size, size))
    return np.clip(0.5 + wave / wave.std() * 0.2, 0, 1)


def smooth(low, high, value):
    t = np.clip((value - low) / (high - low), 0, 1)
    return t * t * (3 - 2 * t)


def masonry(size, tile, rows, columns, seed, ragged):
    """Distance in meters from the nearest joint, and a random tone for each stone."""
    random = np.random.default_rng(seed)
    v, u = np.mgrid[0:size, 0:size] / size
    v = (v + (noise(size, seed + 1, 2) - 0.5) * 0.012) % 1
    u = (u + (noise(size, seed + 2, 2) - 0.5) * 0.012) % 1
    row = np.minimum((v * rows).astype(int), rows - 1)
    across = v * rows - row
    distance = np.minimum(across, 1 - across) * tile / rows
    tone = np.zeros((size, size))
    for index in range(rows):
        starts = (
            np.arange(columns) + random.uniform(-ragged, ragged, columns)
        ) / columns
        starts = np.sort((starts + (index % 2) * 0.5 / columns) % 1)
        ends = np.concatenate([[starts[-1] - 1], starts, [starts[0] + 1]])
        mask = row == index
        at = u[mask]
        right = np.searchsorted(ends, at, side="right")
        gap = np.minimum(at - ends[right - 1], ends[right] - at) * tile
        distance[mask] = np.minimum(distance[mask], gap)
        tone[mask] = random.random(columns)[(right - 2) % columns]
    return distance, tone


def blend(first, second, amount):
    amount = np.asarray(amount)[..., None]
    return np.asarray(first) * (1 - amount) + np.asarray(second) * amount


def paint(name):
    """Color (sRGB), height in meters, roughness, and metalness of a surface."""
    if name == "brick":
        size = 1024
        edge, tone = masonry(size, TILE[name], 12, 5, 3, 0.04)
        grain, damp, moss = (
            noise(size, 4, 1.1, 8),
            noise(size, 5, 2.2),
            noise(size, 6, 1.7, 2),
        )
        worn, chips = noise(size, 7, 1.9, 6), noise(size, 8, 1.8, 14)
        face = smooth(0.003, 0.017, edge - 0.013 * smooth(0.5, 0.85, worn))
        face = face * (1 - 0.75 * smooth(0.72, 0.84, chips))
        color = blend((0.42, 0.27, 0.21), (0.66, 0.42, 0.31), tone)
        color = blend(color, (0.36, 0.29, 0.27), smooth(0.86, 0.9, tone) * 0.7)
        color = color * (0.74 + 0.36 * grain + 0.2 * worn)[..., None]
        color = blend(
            np.asarray((0.40, 0.37, 0.33)) * (0.75 + 0.5 * grain[..., None]),
            color,
            face,
        )
        lime = smooth(0.7, 0.9, noise(size, 9, 1.8, 2, (4, 1)))
        color = blend(color, (0.66, 0.64, 0.58), lime * 0.45)
        green = smooth(0.6, 0.8, moss + 0.16 * (1 - face) + 0.1 * (grain - 0.5))
        color = blend(color, (0.27, 0.33, 0.15), green * 0.85)
        height = (
            face * 0.012
            + grain * 0.0016
            + tone * 0.006
            + worn * 0.003
            + green * grain * 0.003
        )
        rough = 0.9 - 0.5 * smooth(0.5, 0.72, damp) * (0.5 + 0.5 * face)
        return color, height, rough, 0 * rough
    if name == "stone":
        size = 1024
        edge, tone = masonry(size, TILE[name], 6, 4, 13, 0.22)
        grain, chips, damp = (
            noise(size, 14, 1.2, 6),
            noise(size, 15, 1.7, 5),
            noise(size, 16, 2.2),
        )
        crack = smooth(
            0.965, 0.995, 1 - np.abs(noise(size, 17, 1.75, 3) * 2 - 1)
        ) * smooth(0.4, 0.7, damp)
        face = smooth(0.004, 0.034, edge - 0.02 * smooth(0.45, 0.85, chips))
        color = blend((0.43, 0.41, 0.38), (0.67, 0.61, 0.52), tone)
        color = color * (0.66 + 0.42 * grain + 0.26 * chips)[..., None]
        color = blend((0.21, 0.19, 0.17), color, face)
        color = color * (1 - 0.55 * crack[..., None])
        stain = smooth(0.62, 0.86, noise(size, 18, 1.9, 2, (5, 1)))
        color = blend(color, (0.27, 0.27, 0.22), stain * 0.5)
        height = (
            face * 0.022 + chips * 0.009 + grain * 0.0014 + tone * 0.008 - crack * 0.006
        )
        rough = 0.92 - 0.5 * smooth(0.58, 0.76, damp)
        return color, height, rough, 0 * rough
    if name == "slab":
        size = 1024
        grain, chips, damp = (
            noise(size, 24, 1.1, 5),
            noise(size, 25, 1.7, 3),
            noise(size, 26, 2.2),
        )
        pit = smooth(0.7, 0.85, noise(size, 27, 1.5, 22))
        crack = smooth(0.975, 0.997, 1 - np.abs(noise(size, 28, 1.8, 2) * 2 - 1))
        color = blend(
            (0.50, 0.47, 0.42), (0.76, 0.71, 0.62), 0.35 * grain + 0.65 * chips
        )
        color = color * (1 - 0.16 * pit - 0.45 * crack)[..., None]
        lichen = smooth(0.72, 0.8, noise(size, 29, 1.7, 5))
        color = blend(color, (0.55, 0.56, 0.42), lichen * 0.5)
        height = chips * 0.007 + grain * 0.0008 - pit * 0.0007 - crack * 0.003
        rough = 0.87 - 0.42 * smooth(0.52, 0.74, damp)
        return color, height, rough, 0 * rough
    if name == "wood":
        size = 1024
        grain, fine = (
            noise(size, 34, 1.2, 3, (1, 14)),
            noise(size, 36, 0.8, 12, (1, 22)),
        )
        bend = noise(size, 35, 2, 1, (1, 5))
        ring = 0.5 + 0.5 * np.sin(bend * 70)
        crack = smooth(0.8, 0.9, noise(size, 37, 1.5, 4, (1, 26)))
        shade = 0.4 * grain + 0.3 * ring + 0.3 * fine
        color = blend((0.27, 0.18, 0.12), (0.62, 0.45, 0.30), shade)
        color = blend(
            color, (0.44, 0.40, 0.35), smooth(0.5, 0.8, noise(size, 38, 2, 2)) * 0.45
        )
        color = color * (1 - 0.6 * crack[..., None])
        return color, shade * 0.0035 - crack * 0.004, 0.88 - 0.2 * shade, 0 * shade
    if name == "iron":
        size = 1024
        grain, patch = noise(size, 44, 1.1, 6), noise(size, 45, 1.5, 2)
        dent = noise(size, 46, 1.9, 5)
        rust = smooth(0.38, 0.74, patch + 0.45 * (grain - 0.5))
        color = blend((0.40, 0.39, 0.38), (0.30, 0.19, 0.13), rust)
        color = blend(color, (0.47, 0.27, 0.15), smooth(0.55, 0.85, grain) * rust * 0.8)
        color = color * (0.78 + 0.44 * grain[..., None])
        height = rust * 0.0008 + grain * 0.0012 * (0.3 + rust) + dent * 0.003
        return color, height, 0.42 + 0.45 * rust, 0.92 * (1 - rust)
    if name == "fur":
        size = 512
        hair, clump = noise(size, 54, 0.9, 10, (1, 9)), noise(size, 55, 1.6, 3, (1, 3))
        color = blend((0.62, 0.62, 0.62), (1, 1, 1), 0.6 * hair + 0.4 * clump)
        return color, hair * 0.0012 + clump * 0.002, 0.62 + 0.25 * hair, 0 * hair
    if name == "water":
        size = 512
        wave = noise(size, 64, 2.6, 3)
        color = np.broadcast_to([0.16, 0.19, 0.12], (size, size, 3))
        return color, wave * 0.03, 0 * wave + 0.06, 0 * wave
    if name == "web":
        size = 512
        lines = [
            1 - np.abs(noise(size, seed, 1.7, low) * 2 - 1)
            for seed, low in ((74, 3), (75, 7))
        ]
        vein = np.maximum(smooth(0.93, 1, lines[0]), 0.6 * smooth(0.93, 1, lines[1]))
        fold = noise(size, 76, 1.4, 4, (1, 5))
        color = blend((0.72, 0.68, 0.66), (1, 0.9, 0.86), fold)
        color = blend(color, (0.42, 0.26, 0.26), vein * 0.8)
        return color, vein * 0.0012 + fold * 0.0015, 0.5 + 0.2 * fold, 0 * fold
    raise KeyError(name)


def image(name, pixels, data=False):
    size = pixels.shape[0]
    picture = bpy.data.images.new(name, size, size, is_data=data)
    rgba = np.ones((size, size, 4), np.float32)
    rgba[..., :3] = np.clip(pixels, 0, 1)
    picture.pixels.foreach_set(rgba.ravel())
    picture.pack()
    return picture


@cache
def painted(name):
    return paint(name)


def textured(name, tint=(1, 1, 1), label=None):
    """A material with the textures of `name`. Vertex colors multiply it in the game."""
    color, height, rough, metal = painted(name)
    texel = TILE[name] / height.shape[0]
    slope_u = (np.roll(height, -1, 1) - np.roll(height, 1, 1)) / (2 * texel)
    slope_v = (np.roll(height, -1, 0) - np.roll(height, 1, 0)) / (2 * texel)
    normal = np.stack([-slope_u, -slope_v, np.ones_like(height)], -1)
    normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
    packed = np.stack([np.ones_like(rough), rough, metal], -1)

    material = bpy.data.materials.new(label or name)
    nodes, links = material.node_tree.nodes, material.node_tree.links
    shader = nodes["Principled BSDF"]

    def sample(suffix, pixels, data):
        key = f"{name}_{suffix}"
        node = nodes.new("ShaderNodeTexImage")
        node.image = bpy.data.images.get(key) or image(key, pixels, data)
        return node.outputs["Color"]

    links.new(
        sample("color", color * np.asarray(tint), False), shader.inputs["Base Color"]
    )
    split = nodes.new("ShaderNodeSeparateColor")
    links.new(sample("surface", packed, True), split.inputs[0])
    links.new(split.outputs["Green"], shader.inputs["Roughness"])
    links.new(split.outputs["Blue"], shader.inputs["Metallic"])
    bump = nodes.new("ShaderNodeNormalMap")
    links.new(sample("normal", normal * 0.5 + 0.5, True), bump.inputs["Color"])
    links.new(bump.outputs["Normal"], shader.inputs["Normal"])
    return material


def painted_on(name, color, rough, normal):
    """A material whose textures belong to one model."""
    material = bpy.data.materials.new(name)
    material.use_backface_culling = True
    nodes, links = material.node_tree.nodes, material.node_tree.links
    shader = nodes["Principled BSDF"]

    def sample(suffix, pixels, data):
        node = nodes.new("ShaderNodeTexImage")
        node.image = image(f"{name}_{suffix}", pixels, data)
        return node.outputs["Color"]

    links.new(sample("color", color, False), shader.inputs["Base Color"])
    split = nodes.new("ShaderNodeSeparateColor")
    packed = np.stack([np.ones_like(rough), rough, np.zeros_like(rough)], -1)
    links.new(sample("surface", packed[::2, ::2], True), split.inputs[0])
    links.new(split.outputs["Green"], shader.inputs["Roughness"])
    links.new(split.outputs["Blue"], shader.inputs["Metallic"])
    bump = nodes.new("ShaderNodeNormalMap")
    links.new(sample("normal", normal * 0.5 + 0.5, True), bump.inputs["Color"])
    links.new(bump.outputs["Normal"], shader.inputs["Normal"])
    return material


# Color (sRGB), roughness, metalness. The color of vertices multiplies these.
FLAT = {
    "plain": ((1, 1, 1), 0.75, 0),
    "skin": ((1, 1, 1), 0.42, 0),
    "shell": ((1, 1, 1), 0.24, 0),
    "bone": ((0.86, 0.80, 0.66), 0.55, 0),
    "steel": ((0.72, 0.72, 0.72), 0.3, 1),
    "gold": ((1.0, 0.78, 0.36), 0.28, 1),
    "glass": ((1, 1, 1), 0.08, 0),
    "cloth": ((1, 1, 1), 0.92, 0),
    # A rounded mirror always has a spot that sends the player's own light back to them.
    "eye": ((1, 1, 1), 0.3, 1),
    "dark": ((0.02, 0.018, 0.016), 0.95, 0),
}
# Color, and luminance in nits. A white surface 3 m away in a gun light has about 1300.
GLOWING = {"ember": ((1.0, 0.42, 0.12), 5000), "fungus": ((0.35, 1.0, 0.75), 700)}


def flat(name):
    if name in GLOWING:
        color, strength = GLOWING[name]
        base, rough, metal = color, 0.6, 0
    else:
        (base, rough, metal), color, strength = FLAT[name], None, 0
    material = bpy.data.materials.new(name)
    shader = material.node_tree.nodes["Principled BSDF"]

    def linear(value):
        return value / 12.92 if value <= 0.04045 else ((value + 0.055) / 1.055) ** 2.4

    shader.inputs["Base Color"].default_value = (*map(linear, base), 1)
    shader.inputs["Roughness"].default_value = rough
    shader.inputs["Metallic"].default_value = metal
    if color:
        shader.inputs["Emission Color"].default_value = (*map(linear, color), 1)
        shader.inputs["Emission Strength"].default_value = strength
    return material


def material(name):
    """The material called `name` in the open file, created on first use."""
    found = bpy.data.materials.get(name)
    if found:
        return found
    made = textured(name) if name in TILE else flat(name)
    made.use_backface_culling = True
    return made
