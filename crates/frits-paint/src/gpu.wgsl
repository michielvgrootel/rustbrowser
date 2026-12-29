struct Tile {
    index_offset: u32,
    index_count: u32,
    pad0: u32,
    pad1: u32,
};

struct Item {
    rect: vec4<f32>,
    src: vec4<f32>,
    color: vec4<f32>,
    radii: vec4<f32>,
    params: vec4<f32>,
    stop_offsets: array<vec4<f32>, 4>,
    stop_colors: array<vec4<f32>, 4>,
    clips: array<vec4<f32>, 4>,
    clip_radii: array<vec4<f32>, 4>,
    kind: u32,
    clip_count: u32,
    pad: vec2<u32>,
};

@group(0) @binding(0) var<uniform> tile: Tile;
@group(0) @binding(1) var<storage, read> commands: array<Item>;
@group(0) @binding(2) var<storage, read> indices: array<u32>;
@group(0) @binding(3) var atlas: texture_2d<f32>;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VertexOut;
    out.position = vec4<f32>(positions[index], 0.0, 1.0);
    return out;
}

fn axis_cov(p: f32, lo: f32, hi: f32) -> f32 {
    return clamp(min(p + 1.0, hi) - max(p, lo), 0.0, 1.0);
}

fn radius_distance(p: vec2<f32>, r: vec4<f32>, c: vec4<f32>) -> f32 {
    let hw = max(r.z * 0.5, 0.0);
    let hh = max(r.w * 0.5, 0.0);
    let center = r.xy + vec2<f32>(hw, hh);
    let left = p.x < center.x;
    let top = p.y < center.y;
    var radius = c.w;
    if (top) {
        if (left) {
            radius = c.x;
        } else {
            radius = c.y;
        }
    } else {
        if (left) {
            radius = c.w;
        } else {
            radius = c.z;
        }
    }
    radius = min(radius, min(hw, hh));
    radius = max(radius, 0.0);
    let d = abs(p - center) - vec2<f32>(hw - radius, hh - radius);
    let outside = length(max(d, vec2<f32>(0.0, 0.0)));
    let within = min(min(d.x, d.y), 0.0);
    return outside + within - radius;
}

fn inside(p: vec2<f32>, r: vec4<f32>, c: vec4<f32>) -> bool {
    if (p.x < r.x || p.y < r.y || p.x >= r.x + r.z || p.y >= r.y + r.w) {
        return false;
    }
    if (c.x == 0.0 && c.y == 0.0 && c.z == 0.0 && c.w == 0.0) {
        return true;
    }
    return radius_distance(p, r, c) <= 0.0;
}

fn clips_allow(p: vec2<f32>, item: Item) -> bool {
    for (var j = 0u; j < item.clip_count; j = j + 1u) {
        if (!inside(p, item.clips[j], item.clip_radii[j])) {
            return false;
        }
    }
    return true;
}

fn sampled_fill(p: vec2<f32>, item: Item) -> f32 {
    let pixel = floor(p);
    var coverage = 0.0;
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (inside(sample, item.rect, item.radii) && clips_allow(sample, item)) {
                coverage = coverage + 1.0;
            }
        }
    }
    return coverage / 16.0;
}

fn rectangular_fill(p: vec2<f32>, item: Item) -> f32 {
    let pixel = floor(p);
    let r = item.rect;
    return axis_cov(pixel.x, r.x, r.x + r.z) * axis_cov(pixel.y, r.y, r.y + r.w);
}

fn gradient_color(item: Item, p: vec2<f32>) -> vec4<f32> {
    let count = u32(item.params.y);
    if (count == 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let angle = item.params.x;
    let direction = vec2<f32>(sin(angle), -cos(angle));
    let r = item.rect;
    let length = max(r.z * abs(direction.x) + r.w * abs(direction.y), 0.001);
    let center = r.xy + r.zw * 0.5;
    let along = dot(p - center, direction);
    let t = clamp(along / length + 0.5, 0.0, 1.0);
    var previous_offset = item.stop_offsets[0].x;
    var previous_color = item.stop_colors[0];
    if (t <= previous_offset) {
        return previous_color;
    }
    for (var j = 1u; j < count; j = j + 1u) {
        let next_offset = item.stop_offsets[j].x;
        if (t <= next_offset) {
            let k = clamp((t - previous_offset) / max(next_offset - previous_offset, 0.000001), 0.0, 1.0);
            return mix(previous_color, item.stop_colors[j], k);
        }
        previous_offset = next_offset;
        previous_color = item.stop_colors[j];
    }
    return item.stop_colors[count - 1u];
}

fn textured_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    let d = item.rect;
    if (p.x < d.x || p.y < d.y || p.x >= d.x + d.z || p.y >= d.y + d.w) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    if (!clips_allow(p, item)) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let fx = (p.x - d.x) / d.z;
    let fy = (p.y - d.y) / d.w;
    let s = item.src;
    let tx = clamp(s.x + fx * s.z, s.x, s.x + s.z - 0.001);
    let ty = clamp(s.y + fy * s.w, s.y, s.y + s.w - 0.001);
    let texel = textureLoad(atlas, vec2<i32>(i32(tx), i32(ty)), 0i);
    if (item.kind == 2u) {
        let coverage = texel.a;
        return vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
    }
    return vec4<f32>(texel.rgb * texel.a, texel.a);
}

fn over(dst: vec4<f32>, src: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - src.a);
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    let p = input.position.xy;
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var j = 0u; j < tile.index_count; j = j + 1u) {
        let item = commands[indices[tile.index_offset + j]];
        if (item.kind == 0u) {
            let r = item.rect;
            if (p.x < r.x - 1.0 || p.y < r.y - 1.0 || p.x > r.x + r.z + 1.0 || p.y > r.y + r.w + 1.0) {
                continue;
            }
            var coverage = rectangular_fill(p, item);
            if ((u32(item.params.z) & 1u) != 0u) {
                coverage = sampled_fill(p, item);
            }
            let src = vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
            acc = over(acc, src);
        } else if (item.kind == 1u) {
            let r = item.rect;
            if (p.x < r.x - 1.0 || p.y < r.y - 1.0 || p.x > r.x + r.z + 1.0 || p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, sampled_gradient(p, item));
        } else if (item.kind == 2u || item.kind == 3u) {
            acc = over(acc, textured_pixel(p, item));
        }
    }
    return acc;
}


fn sampled_gradient(p: vec2<f32>, item: Item) -> vec4<f32> {
    let pixel = floor(p);
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (inside(sample, item.rect, item.radii) && clips_allow(sample, item)) {
                acc = acc + gradient_color(item, sample);
            }
        }
    }
    return acc / 16.0;
}
