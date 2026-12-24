"""Names for the types that the scripts share."""

from collections.abc import Sequence
from typing import Any

import bmesh
import numpy as np

type Array = np.ndarray[Any, Any]
type Faces = list[bmesh.types.BMFace]
# Three numbers. A `Vector` is one too.
type Point = Sequence[float]
# How far each joint moves, turns, and grows. What is left out stays at rest.
type Pose = dict[str, tuple[Point | None, ...]]
# The share of each joint at a point.
type Weights = dict[str, float]
