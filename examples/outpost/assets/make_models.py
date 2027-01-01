#!/usr/bin/env python3
"""Writes hero.glb and windmill.glb, the models of the Outpost example.

Everything in them is made by this script: shapes, skeleton, animations. They are original work
and, like the rest of Keel, under the MIT licence. Needs only Python: `python3 make_models.py`.
"""
import json, math, struct
from pathlib import Path

# ---------- Small vector and quaternion helpers ----------


def cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def sub(a, b):
    return tuple(x - y for x, y in zip(a, b))


def unit(v):
    n = math.sqrt(sum(x * x for x in v)) or 1.0
    return tuple(x / n for x in v)


def mul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return (aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz)


def turn(x=0.0, y=0.0, z=0.0):
    """Degrees around y, then x, then z."""
    def about(axis, d):
        h = math.radians(d) / 2
        return tuple(a * math.sin(h) for a in axis) + (math.cos(h),)
    return mul(mul(about((0, 1, 0), y), about((1, 0, 0), x)), about((0, 0, 1), z))


# ---------- glTF writing ----------


class Glb:
    def __init__(self, name):
        self.bin = bytearray()
        self.doc = {"asset": {"version": "2.0", "generator": "make_models.py", "copyright": "Keel contributors, MIT licence"},
                    "scene": 0, "scenes": [{"name": name, "nodes": []}], "nodes": [], "meshes": [], "materials": [],
                    "accessors": [], "bufferViews": [], "buffers": [{}], "animations": []}

    def add(self, kind, value):
        self.doc[kind].append(value)
        return len(self.doc[kind]) - 1

    def data(self, rows, fmt, kind, bounds=False, target=None):
        """An accessor of `rows` (tuples), stored as the struct letter `fmt`."""
        while len(self.bin) % 4:
            self.bin.append(0)
        view = {"buffer": 0, "byteOffset": len(self.bin)}
        for r in rows:
            self.bin += struct.pack("<%d%s" % (len(r), fmt), *r)
        view["byteLength"] = len(self.bin) - view["byteOffset"]
        if target:
            view["target"] = target
        types = {"f": 5126, "H": 5123, "I": 5125, "B": 5121}
        acc = {"bufferView": self.add("bufferViews", view), "componentType": types[fmt], "count": len(rows), "type": kind}
        if bounds:
            stored = [struct.unpack("<%df" % len(r), struct.pack("<%df" % len(r), *r)) for r in rows]
            acc["min"] = [min(c) for c in zip(*stored)]
            acc["max"] = [max(c) for c in zip(*stored)]
        return self.add("accessors", acc)

    def material(self, name, rgb, rough=0.8, metal=0.0, glow=None):
        # Colours are given as they look (sRGB); glTF stores linear light.
        linear = lambda c: [round((v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4), 5) for v in c]
        rgb = [int(rgb[i:i + 2], 16) / 255 for i in (1, 3, 5)]
        m = {"name": name, "pbrMetallicRoughness": {"baseColorFactor": linear(rgb) + [1.0], "roughnessFactor": rough, "metallicFactor": metal}}
        if glow:
            m["emissiveFactor"] = glow
        return self.add("materials", m)

    def primitive(self, part, material, skinned=False, morph=None):
        at = {"POSITION": self.data(part.pos, "f", "VEC3", True, 34962), "NORMAL": self.data(part.normals(), "f", "VEC3", False, 34962)}
        if skinned:
            at["JOINTS_0"] = self.data([w[0] for w in part.weights], "B", "VEC4", False, 34962)
            at["WEIGHTS_0"] = self.data([w[1] for w in part.weights], "f", "VEC4", False, 34962)
        p = {"attributes": at, "indices": self.data([(i,) for i in part.index], "H", "SCALAR", False, 34963), "material": material}
        if morph:
            p["targets"] = [{"POSITION": self.data(m, "f", "VEC3", True)} for m in morph]
        return p

    def clip(self, name, channels):
        """`channels` maps (node, path) to a list of (time, value)."""
        samplers, out = [], []
        for (node, path), keys in channels.items():
            kind = {"rotation": "VEC4", "weights": "SCALAR"}.get(path, "VEC3")
            values = []
            for _, v in keys:
                # Neighbouring keys take the short way round.
                if path == "rotation" and values and sum(a * b for a, b in zip(v, values[-1])) < 0:
                    v = tuple(-c for c in v)
                values.append(tuple(v))
            samplers.append({"input": self.data([(t,) for t, _ in keys], "f", "SCALAR", True), "output": self.data(values, "f", kind), "interpolation": "LINEAR"})
            out.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": path}})
        self.add("animations", {"name": name, "samplers": samplers, "channels": out})

    def save(self, path):
        while len(self.bin) % 4:
            self.bin.append(0)
        self.doc["buffers"][0]["byteLength"] = len(self.bin)
        text = json.dumps(self.doc, separators=(",", ":")).encode()
        text += b" " * (-len(text) % 4)
        body = struct.pack("<II", len(text), 0x4E4F534A) + text + struct.pack("<II", len(self.bin), 0x004E4942) + bytes(self.bin)
        path.write_bytes(struct.pack("<III", 0x46546C67, 2, 12 + len(body)) + body)
        print(path.name, 12 + len(body), "bytes")


class Part:
    """Triangles with smooth normals, and the joints each point follows."""

    def __init__(self):
        self.pos, self.index, self.weights = [], [], []

    def loft(self, rings, around=18):
        """A closed skin over rings: (x, y, z, radius across, radius deep, {joint: weight})."""
        first = len(self.pos)
        for x, y, z, rx, rz, w in rings:
            pairs = sorted(w.items(), key=lambda p: -p[1])[:4]
            pairs += [(0, 0.0)] * (4 - len(pairs))
            for i in range(around):
                a = 2 * math.pi * i / around
                self.pos.append((x + rx * math.cos(a), y, z + rz * math.sin(a)))
                self.weights.append((tuple(p[0] for p in pairs), tuple(p[1] for p in pairs)))
        for r in range(len(rings) - 1):
            for i in range(around):
                a, b = first + r * around + i, first + r * around + (i + 1) % around
                c, d = a + around, b + around
                self.index += [a, c, b, b, c, d]  # rings go upwards
        return self

    def ball(self, x, y, z, rx, ry, rz, w, steps=10, around=18, low=-1.0, high=1.0):
        rings = []
        for i in range(steps + 1):
            t = low + (high - low) * i / steps
            a = t * math.pi / 2
            r = max(math.cos(a), 0.002)
            rings.append((x, y + ry * math.sin(a), z, rx * r, rz * r, w))
        return self.loft(rings, around)

    def box(self, x, y, z, w, h, d, joints):
        """With its own points for each side, so that its edges stay sharp."""
        for axis in range(3):
            for s in (-1, 1):
                first = len(self.pos)
                u, v = (axis + 1) % 3, (axis + 2) % 3
                for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
                    p = [0, 0, 0]
                    p[axis], p[u], p[v] = s, a * s, b
                    self.pos.append((x + p[0] * w / 2, y + p[1] * h / 2, z + p[2] * d / 2))
                    self.weights.append(((joints, 0, 0, 0), (1.0, 0.0, 0.0, 0.0)))
                self.index += [first, first + 1, first + 2, first, first + 2, first + 3]
        return self

    def normals(self):
        out = [[0.0, 0.0, 0.0] for _ in self.pos]
        for a, b, c in zip(*[iter(self.index)] * 3):
            n = cross(sub(self.pos[b], self.pos[a]), sub(self.pos[c], self.pos[a]))
            for i in (a, b, c):
                for k in range(3):
                    out[i][k] += n[k]
        return [unit(n) if any(n) else (0.0, 1.0, 0.0) for n in out]


# ---------- The hero ----------

# Name, parent, place in the world. The left side is +x, and the hero looks along +z.
BONES = [
    ("Hips", None, (0, 0.86, 0)), ("Spine", "Hips", (0, 1.0, 0)), ("Chest", "Spine", (0, 1.17, 0)), ("Head", "Chest", (0, 1.38, 0)),
]
for side, s in (("L", 1), ("R", -1)):
    BONES += [("Arm" + side, "Chest", (s * 0.215, 1.29, 0)), ("Fore" + side, "Arm" + side, (s * 0.235, 1.05, 0)), ("Hand" + side, "Fore" + side, (s * 0.24, 0.83, 0)),
              ("Thigh" + side, "Hips", (s * 0.095, 0.82, 0)), ("Shin" + side, "Thigh" + side, (s * 0.1, 0.46, 0)), ("Foot" + side, "Shin" + side, (s * 0.1, 0.09, 0))]
JOINT = {b[0]: i for i, b in enumerate(BONES)}
PLACE = {b[0]: b[2] for b in BONES}


def mix(*pairs):
    out = {}
    for name, w in pairs:
        if w > 0:
            out[JOINT[name]] = out.get(JOINT[name], 0) + w
    return out


def limb(part, upper, lower, top, bottom, radii):
    """A tube along two bones that bends softly at the joint between them."""
    (x0, y0, z0), (x1, y1, z1), joint = top, bottom, PLACE[lower][1]
    rings = []
    for i in range(15):
        t = i / 14
        y = y1 + (y0 - y1) * t
        r = radii[0] + (radii[1] - radii[0]) * t
        r *= math.sqrt(max(1 - max(0, 1 - i / 2.0) ** 2, 0.0004)) * math.sqrt(max(1 - max(0, 1 - (14 - i) / 2.0) ** 2, 0.0004))
        up = min(max((y - joint) / 0.1 + 0.5, 0), 1)
        rings.append((x1 + (x0 - x1) * t, y, z1 + (z0 - z1) * t, r, r, mix((upper, up), (lower, 1 - up))))
    part.loft(rings, 14)


def hero():
    g = Glb("Hero")
    for name, parent, place in BONES:
        g.add("nodes", {"name": name, "translation": list(sub(place, PLACE[parent]) if parent else place)})
    for i, (_, parent, _) in enumerate(BONES):
        if parent:
            g.doc["nodes"][JOINT[parent]].setdefault("children", []).append(i)
    coat, trousers, boots, skin = Part(), Part(), Part(), Part()
    scarf, pack, hair, metal = Part(), Part(), Part(), Part()
    # The coat flares a little below the belt.
    coat.loft([
        (0, 0.70, 0, 0.002, 0.002, mix(("Hips", 1))), (0, 0.70, 0, 0.195, 0.155, mix(("Hips", 1))), (0, 0.74, 0, 0.19, 0.15, mix(("Hips", 1))),
        (0, 0.84, 0, 0.165, 0.13, mix(("Hips", 1))), (0, 0.93, 0, 0.15, 0.118, mix(("Hips", 0.6), ("Spine", 0.4))),
        (0, 1.0, 0, 0.155, 0.12, mix(("Hips", 0.2), ("Spine", 0.8))), (0, 1.1, 0, 0.175, 0.13, mix(("Spine", 0.6), ("Chest", 0.4))),
        (0, 1.2, 0, 0.192, 0.135, mix(("Chest", 1))), (0, 1.28, 0, 0.19, 0.13, mix(("Chest", 1))), (0, 1.34, 0, 0.15, 0.11, mix(("Chest", 1))),
        (0, 1.38, 0, 0.09, 0.08, mix(("Chest", 1))), (0, 1.39, 0, 0.002, 0.002, mix(("Chest", 1)))], 24)
    metal.loft([(0, y, 0, r + 0.006, r * 0.79 + 0.006, mix(("Hips", 0.6), ("Spine", 0.4))) for y, r in ((0.905, 0.12), (0.906, 0.155), (0.945, 0.152), (0.946, 0.12))], 24)
    for side, s in (("L", 1), ("R", -1)):
        limb(coat, "Arm" + side, "Fore" + side, (s * 0.2, 1.345, 0), (s * 0.24, 0.84, 0), (0.05, 0.072))
        limb(trousers, "Thigh" + side, "Shin" + side, (s * 0.09, 0.88, 0), (s * 0.1, 0.2, 0), (0.06, 0.088))
        skin.ball(s * 0.243, 0.80, 0.005, 0.042, 0.06, 0.05, mix(("Hand" + side, 1)), 8, 12)
        foot = mix(("Foot" + side, 1))
        boots.loft([(s * 0.1, 0.0, 0.035, 0.002, 0.002, foot), (s * 0.1, 0.0, 0.035, 0.064, 0.118, foot), (s * 0.1, 0.03, 0.035, 0.068, 0.122, foot),
                    (s * 0.1, 0.075, 0.025, 0.064, 0.105, foot), (s * 0.1, 0.12, 0.0, 0.066, 0.072, foot),
                    (s * 0.1, 0.22, 0.0, 0.074, 0.076, mix(("Shin" + side, 1))), (s * 0.1, 0.26, 0.0, 0.078, 0.08, mix(("Shin" + side, 1))), (s * 0.1, 0.262, 0.0, 0.002, 0.002, mix(("Shin" + side, 1)))], 16)
    head = mix(("Head", 1))
    skin.ball(0, 1.565, 0, 0.165, 0.175, 0.16, head, 14, 24)
    for s in (1, -1):
        skin.ball(s * 0.163, 1.55, 0, 0.022, 0.035, 0.03, head, 6, 10)
    skin.ball(0, 1.535, 0.158, 0.018, 0.016, 0.02, head, 6, 10)
    # Hair: a cap that sits back on the head, and a tuft.
    hair.ball(0, 1.6, -0.022, 0.178, 0.168, 0.172, head, 10, 24, low=0.02)
    hair.ball(0, 1.535, -0.055, 0.166, 0.13, 0.135, head, 10, 24)
    hair.ball(0.03, 1.765, 0.02, 0.06, 0.035, 0.085, head, 6, 12)
    chest = mix(("Chest", 1))
    scarf.loft([(0, 1.335, 0.005, 0.07, 0.06, chest), (0, 1.335, 0.005, 0.125, 0.112, chest), (0, 1.365, 0.005, 0.14, 0.125, chest), (0, 1.4, 0.005, 0.125, 0.112, chest), (0, 1.415, 0.005, 0.07, 0.06, chest)], 20)
    scarf.loft([(0.07, 1.14, 0.143, 0.002, 0.002, chest), (0.07, 1.14, 0.143, 0.04, 0.014, chest), (0.07, 1.34, 0.128, 0.032, 0.016, chest), (0.07, 1.345, 0.128, 0.002, 0.002, chest)], 10)
    pack.ball(0, 1.17, -0.185, 0.14, 0.17, 0.085, chest, 10, 20)
    pack.ball(0, 1.37, -0.17, 0.16, 0.045, 0.05, chest, 8, 16)
    materials = [(coat, g.material("Coat", "#e0703a", 0.85)), (trousers, g.material("Trousers", "#33405c", 0.9)), (boots, g.material("Boots", "#5b3a29", 0.6)),
                 (skin, g.material("Skin", "#f0c19c", 0.7)), (scarf, g.material("Scarf", "#2fa59a", 0.95)), (pack, g.material("Pack", "#86684a", 0.9)),
                 (hair, g.material("Hair", "#3b2620", 0.75)), (metal, g.material("Belt", "#3a2a20", 0.5))]
    body = g.add("meshes", {"name": "Body", "primitives": [g.primitive(p, m, skinned=True) for p, m in materials]})
    inverse = [(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, -b[2][0], -b[2][1], -b[2][2], 1) for b in BONES]
    g.doc["skins"] = [{"name": "Skeleton", "joints": list(range(len(BONES))), "skeleton": 0, "inverseBindMatrices": g.data(inverse, "f", "MAT4")}]
    skinned = g.add("nodes", {"name": "Body", "mesh": body, "skin": 0})
    # The eyes hang on the head by themselves. Their one morph target closes them.
    eyes = Part()
    for s in (1, -1):
        eyes.ball(s * 0.06, 0, 0, 0.021, 0.034, 0.016, mix(("Head", 1)), 8, 14)
    closed = [(0.0, -y * 0.9 - 0.006, 0.0) for _, y, _ in eyes.pos]
    face = g.add("meshes", {"name": "Eyes", "primitives": [g.primitive(eyes, g.material("Eyes", "#1d1a22", 0.25), morph=[closed])], "weights": [0.0], "extras": {"targetNames": ["Blink"]}})
    g.doc["nodes"][JOINT["Head"]].setdefault("children", []).append(g.add("nodes", {"name": "Eyes", "mesh": face, "translation": [0, 0.20, 0.15]}))
    g.doc["scenes"][0]["nodes"] = [0, skinned]

    # Animations. A pose gives degrees for each joint, and how far the hips move.
    def clip(name, seconds, pose, keys):
        channels = {}
        for k in range(keys + 1):
            turns, hips = pose(k / keys)
            for bone in JOINT:
                x, y, z = turns.get(bone, (0, 0, 0))
                channels.setdefault((JOINT[bone], "rotation"), []).append((seconds * k / keys, turn(x, y, z)))
            channels.setdefault((0, "translation"), []).append((seconds * k / keys, tuple(a + b for a, b in zip(PLACE["Hips"], hips))))
        g.clip(name, channels)

    def idle(t):
        b = math.sin(2 * math.pi * t)
        slow = math.sin(2 * math.pi * t + 1.1)
        return {"Spine": (1.5 * b, 0, 0), "Chest": (1.5 * b, 2 * slow, 0), "Head": (-2 * b, 5 * slow, 0), "ArmL": (3 * b, 0, 7 + b), "ArmR": (3 * b, 0, -7 - b),
                "ForeL": (-14 - 3 * b, 0, 0), "ForeR": (-14 - 3 * b, 0, 0), "ThighL": (-3, 0, 2), "ThighR": (1, 0, -2), "ShinL": (4, 0, 0), "ShinR": (1, 0, 0), "FootL": (-1, 0, 0), "FootR": (-2, 0, 0)}, (0, -0.004 + 0.004 * b, 0)

    def stride(swing, knee, lean, arm, elbow, bob, twist):
        def pose(t):
            p = 2 * math.pi * t
            turns = {"Hips": (lean * 0.5, twist * math.sin(p), 2.5 * math.cos(p)), "Spine": (lean * 0.5, -twist * math.sin(p), 0), "Chest": (0, -1.6 * twist * math.sin(p), 0), "Head": (-lean * 0.8, 1.4 * twist * math.sin(p), 0)}
            for side, q, s in (("L", p, 1), ("R", p + math.pi, -1)):
                # Forward is a turn below zero. The knee bends while the leg comes forward.
                thigh = -swing * math.sin(q) - knee * 0.16
                shin = 6 + knee * max(0.0, math.cos(q + 0.35)) ** 1.5
                turns["Thigh" + side] = (thigh, 0, 0)
                turns["Shin" + side] = (shin, 0, 0)
                turns["Foot" + side] = (-(thigh + shin) * 0.55 + 10 * max(0.0, -math.cos(q)) * (swing / 30), 0, 0)
                turns["Arm" + side] = (arm * math.sin(q), 0, s * 8)
                turns["Fore" + side] = (-elbow + 12 * math.sin(q), 0, 0)
            return turns, (0, -bob * 0.9 + bob * math.cos(2 * p + 0.3 + math.pi), 0)
        return pose

    def keyed(frames):
        """Poses at moments, eased from one to the next."""
        def pose(t):
            for (t0, a, ha), (t1, b, hb) in zip(frames, frames[1:]):
                if t <= t1:
                    f = (t - t0) / (t1 - t0)
                    f = f * f * (3 - 2 * f)
                    return {n: tuple(x + (y - x) * f for x, y in zip(a.get(n, (0, 0, 0)), b.get(n, (0, 0, 0)))) for n in JOINT}, tuple(x + (y - x) * f for x, y in zip(ha, hb))
            return frames[-1][1], frames[-1][2]
        return pose

    stand = idle(0.0)[0]
    crouch = {"Hips": (14, 0, 0), "Spine": (10, 0, 0), "Head": (-18, 0, 0), "ArmL": (40, 0, 10), "ArmR": (40, 0, -10), "ForeL": (-30, 0, 0), "ForeR": (-30, 0, 0),
              "ThighL": (-52, 0, 0), "ThighR": (-40, 0, 0), "ShinL": (66, 0, 0), "ShinR": (62, 0, 0), "FootL": (-28, 0, 0), "FootR": (-32, 0, 0)}
    leap = {"Spine": (-6, 0, 0), "Head": (-8, 0, 0), "ArmL": (-120, 0, 22), "ArmR": (-95, 0, -28), "ForeL": (-25, 0, 0), "ForeR": (-35, 0, 0),
            "ThighL": (-34, 0, 0), "ThighR": (18, 0, 0), "ShinL": (48, 0, 0), "ShinR": (22, 0, 0), "FootL": (18, 0, 0), "FootR": (32, 0, 0)}
    fall = {"Spine": (6, 0, 0), "Head": (6, 0, 0), "ArmL": (-35, 0, 68), "ArmR": (-25, 0, -72), "ForeL": (-28, 0, 0), "ForeR": (-28, 0, 0),
            "ThighL": (-30, 0, 3), "ThighR": (-10, 0, -3), "ShinL": (34, 0, 0), "ShinR": (26, 0, 0), "FootL": (8, 0, 0), "FootR": (12, 0, 0)}
    up = lambda z: {**stand, "Spine": (-4, 0, 0), "Head": (-10, 0, z / 3), "ArmL": (-10, 0, 150 + z), "ArmR": (-10, 0, -150 + z), "ForeL": (0, 0, 18), "ForeR": (0, 0, -18)}
    clip("Idle", 3.2, idle, 16)
    clip("Walk", 1.0, stride(27, 52, 4, 26, 22, 0.018, 5), 20)
    clip("Run", 0.62, stride(46, 92, 15, 48, 82, 0.045, 8), 20)
    clip("Jump", 0.8, keyed([(0.0, crouch, (0, -0.1, 0)), (0.2, leap, (0, 0.02, 0)), (0.5, leap, (0, 0.02, 0)), (1.0, fall, (0, 0, 0))]), 16)
    clip("Cheer", 1.8, keyed([(0.0, stand, (0, 0, 0)), (0.16, {**crouch}, (0, -0.12, 0)), (0.32, up(0), (0, 0.12, 0)), (0.48, up(14), (0, 0, 0)), (0.62, up(-14), (0, 0.06, 0)), (0.78, up(10), (0, 0, 0)), (1.0, stand, (0, 0, 0))]), 36)
    return g


# ---------- The windmill ----------


def windmill():
    g = Glb("Windmill")
    stone, wood, sail, roof = Part(), Part(), Part(), Part()
    one = {0: 1.0}
    stone.loft([(0, 0, 0, 0.01, 0.01, one), (0, 0, 0, 1.25, 1.25, one), (0, 0.25, 0, 1.2, 1.2, one), (0, 3.4, 0, 0.85, 0.85, one), (0, 3.4, 0, 0.01, 0.01, one)], 28)
    roof.loft([(0, 3.38, 0, 0.01, 0.01, one), (0, 3.38, 0, 1.02, 1.02, one), (0, 3.5, 0, 0.98, 0.98, one), (0, 4.35, 0, 0.02, 0.02, one)], 28)
    wood.box(0, 0.62, 1.1, 0.62, 1.25, 0.25, 0)
    wood.box(0, 2.35, 0.93, 0.34, 0.4, 0.14, 0)
    mats = [g.material("Stone", "#d9cfbd", 0.95), g.material("Roof", "#a8483a", 0.8), g.material("Wood", "#6b4a33", 0.85), g.material("Sail", "#f4ead6", 0.9)]
    tower = g.add("meshes", {"name": "Tower", "primitives": [g.primitive(stone, mats[0]), g.primitive(roof, mats[1]), g.primitive(wood, mats[2])]})
    beams, hub = Part(), Part()
    beams.box(0, 0, 0, 0.1, 4.3, 0.08, 0)
    beams.box(0, 0, 0, 4.3, 0.1, 0.08, 0)
    hub.ball(0, 0, 0.05, 0.17, 0.17, 0.17, one, 8, 16)
    for x, y, w, h in ((0.27, 1.3, 0.44, 1.5), (-0.27, -1.3, 0.44, 1.5), (1.3, -0.27, 1.5, 0.44), (-1.3, 0.27, 1.5, 0.44)):
        sail.box(x, y, 0, w, h, 0.03, 0)
    blades = g.add("meshes", {"name": "Blades", "primitives": [g.primitive(beams, mats[2]), g.primitive(hub, mats[2]), g.primitive(sail, mats[3])]})
    top = g.add("nodes", {"name": "Blades", "mesh": blades, "translation": [0, 3.0, 1.12]})
    g.doc["scenes"][0]["nodes"] = [g.add("nodes", {"name": "Tower", "mesh": tower, "children": [top]})]
    g.clip("Turn", {(top, "rotation"): [(k * 1.5, turn(z=-90.0 * k)) for k in range(5)]})
    return g


if __name__ == "__main__":
    here = Path(__file__).resolve().parent
    hero().save(here / "hero.glb")
    windmill().save(here / "windmill.glb")
