import pprint
import json
import argparse
from sympy import Symbol, Eq, nsolve

b_x, b_y, b_z, s_x, s_y, s_z = map(Symbol, "b_x b_y b_z s_x s_y s_z".split())

# Accelerometer readings in m/s², one per resting orientation.
x_x, x_y, x_z = [0.13028911, 0.12664859, 9.98692131]
y_x, y_y, y_z = [-9.50260544, 0.07374427, -2.35186720]
z_x, z_y, z_z = [0.17701271, 7.17228413, -6.64125538]
a_x, a_y, a_z = [8.29341698, 4.16669178, -3.09963512]
c_x, c_y, c_z = [3.54227853, 5.16701508, 7.60187197]
d_x, d_y, d_z = [2.97791672, -2.96459055, 9.08387566]

# Local gravity in Houston, m/s².
g = 9.79281

# Each reading, once scaled and biased, must have magnitude g.
eq1 = Eq((s_x * x_x + b_x) ** 2 + (s_y * x_y + b_y) ** 2 + (s_z * x_z + b_z) ** 2, g**2)
eq2 = Eq((s_x * y_x + b_x) ** 2 + (s_y * y_y + b_y) ** 2 + (s_z * y_z + b_z) ** 2, g**2)
eq3 = Eq((s_x * z_x + b_x) ** 2 + (s_y * z_y + b_y) ** 2 + (s_z * z_z + b_z) ** 2, g**2)
eq4 = Eq((s_x * a_x + b_x) ** 2 + (s_y * a_y + b_y) ** 2 + (s_z * a_z + b_z) ** 2, g**2)
eq5 = Eq((s_x * c_x + b_x) ** 2 + (s_y * c_y + b_y) ** 2 + (s_z * c_z + b_z) ** 2, g**2)
eq6 = Eq((s_x * d_x + b_x) ** 2 + (s_y * d_y + b_y) ** 2 + (s_z * d_z + b_z) ** 2, g**2)

solution = nsolve(
    (eq1, eq2, eq3, eq4, eq5, eq6), (b_x, b_y, b_z, s_x, s_y, s_z), (0, 0, 0, 1, 1, 1)
)

# The equations correct a reading to s * reading + b. The file holds the sensor's own bias and
# scale, which its readers remove as (reading - b) / s.
fit = [float(value) for value in solution]
solution_dict = {
    "b_x": -fit[0] / fit[3],
    "b_y": -fit[1] / fit[4],
    "b_z": -fit[2] / fit[5],
    "s_x": 1 / fit[3],
    "s_y": 1 / fit[4],
    "s_z": 1 / fit[5],
}

pprint.pprint(solution_dict)

parser = argparse.ArgumentParser(description="Save solution to a file.")
parser.add_argument("output_file", type=str, help="Output file to save the solution")
args = parser.parse_args()

with open(args.output_file, "w") as f:
    json.dump(solution_dict, f, indent=4)
