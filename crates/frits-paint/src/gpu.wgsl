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
    stop_offsets: array<vec4<f32>, 16>,
    stop_colors: array<vec4<f32>, 16>,
    clips: array<vec4<f32>, 4>,
    clip_radii: array<vec4<f32>, 4>,
    kind: u32,
    clip_count: u32,
    pad: vec2<u32>,
};

struct Quad {
    dst: vec4<f32>,
    src: vec4<f32>,
};

@group(0) @binding(0) var<uniform> tile: Tile;
@group(0) @binding(1) var<storage, read> commands: array<Item>;
@group(0) @binding(2) var<storage, read> indices: array<u32>;
@group(0) @binding(3) var atlas: texture_2d<f32>;
@group(0) @binding(4) var<storage, read> quads: array<Quad>;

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

fn shadow_radius_distance(p: vec2<f32>, r: vec4<f32>, c: vec4<f32>) -> f32 {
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
    let within = min(min(d.x, max(d.y, 0.0)), 0.0);
    return outside + within - radius;
}

fn shadow_coverage(d: f32, blur: f32) -> f32 {
    if (blur <= 0.0) {
        return select(0.0, 1.0, d <= 0.0);
    }
    return clamp(1.0 - d / blur, 0.0, 1.0);
}

fn shadow_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    let pixel = floor(p);
    let r = item.rect;
    if (pixel.x < floor(r.x) || pixel.y < floor(r.y)
        || pixel.x >= ceil(r.x + r.z) || pixel.y >= ceil(r.y + r.w)) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let blur = item.params.x;
    let square = item.radii.x == 0.0 && item.radii.y == 0.0
        && item.radii.z == 0.0 && item.radii.w == 0.0;
    if (square && item.clip_count == 0u) {
        let d = shadow_radius_distance(p, item.src, item.radii);
        let coverage = shadow_coverage(d, blur);
        return vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
    }
    if (item.clip_count == 0u) {
        let p00 = vec2<f32>(pixel.x, pixel.y);
        let p10 = vec2<f32>(pixel.x + 1.0, pixel.y);
        let p01 = vec2<f32>(pixel.x, pixel.y + 1.0);
        let p11 = vec2<f32>(pixel.x + 1.0, pixel.y + 1.0);
        if (inside(p00, item.src, item.radii) && inside(p10, item.src, item.radii)
            && inside(p01, item.src, item.radii) && inside(p11, item.src, item.radii)) {
            return item.color;
        }
    }
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (clips_allow(sample, item)) {
                let d = shadow_radius_distance(sample, item.src, item.radii);
                let coverage = shadow_coverage(d, blur);
                acc = acc + vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
            }
        }
    }
    return acc / 16.0;
}

fn border_edge(p: vec2<f32>, item: Item) -> vec2<f32> {
    let r = item.rect;
    let w = item.stop_offsets[1];
    var best = 1000000.0;
    var edge = -1.0;
    var t = 0.0;
    if (w.x > 0.0) {
        let value = (p.y - r.y) / w.x;
        if (value < best) {
            best = value;
            edge = 0.0;
            t = value;
        }
    }
    if (w.y > 0.0) {
        let value = (r.x + r.z - p.x) / w.y;
        if (value < best) {
            best = value;
            edge = 1.0;
            t = value;
        }
    }
    if (w.z > 0.0) {
        let value = (r.y + r.w - p.y) / w.z;
        if (value < best) {
            best = value;
            edge = 2.0;
            t = value;
        }
    }
    if (w.w > 0.0) {
        let value = (p.x - r.x) / w.w;
        if (value < best) {
            best = value;
            edge = 3.0;
            t = value;
        }
    }
    return vec2<f32>(edge, t);
}

fn border_color(p: vec2<f32>, item: Item) -> vec4<f32> {
    let info = border_edge(p, item);
    let edge = i32(info.x);
    if (edge < 0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let index = u32(edge);
    let style = u32(item.stop_offsets[2][index]);
    let width = item.stop_offsets[1][index];
    var color = item.stop_colors[index];
    if (color.a <= 0.0 || style == 0u || style == 1u) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let t = info.y;
    if (style == 3u || style == 4u) {
        let period = select(width * 2.0, width * 4.0, style == 3u);
        let painted = select(width, width * 3.0, style == 3u);
        if (period <= 0.0) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        let along = select(p.x, p.y, index == 1u || index == 3u);
        let phase = along - floor(along / period) * period;
        if (phase >= painted) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
    } else if (style == 5u) {
        if (t > 1.0 / 3.0 && t < 2.0 / 3.0) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
    } else if (style >= 6u) {
        let sunk = style == 6u || style == 8u;
        let shadowed = sunk == (index == 0u || index == 3u);
        let lit = shadowed == (t >= 0.5);
        if (lit) {
            color = vec4<f32>(color.rgb + (vec3<f32>(1.0, 1.0, 1.0) - color.rgb) * 0.35, color.a);
        } else {
            color = vec4<f32>(color.rgb * 0.65, color.a);
        }
    }
    return vec4<f32>(color.rgb * color.a, color.a);
}

fn border_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    let pixel = floor(p);
    let r = item.rect;
    if (pixel.x < floor(r.x) || pixel.y < floor(r.y)
        || pixel.x >= ceil(r.x + r.z) || pixel.y >= ceil(r.y + r.w)) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let inner_radii = item.stop_offsets[0];
    let square = item.radii.x == 0.0 && item.radii.y == 0.0
        && item.radii.z == 0.0 && item.radii.w == 0.0;
    let general = item.params.y > 0.5;
    if (!general && square && item.clip_count == 0u) {
        let outer = axis_cov(pixel.x, r.x, r.x + r.z)
            * axis_cov(pixel.y, r.y, r.y + r.w);
        let inner = axis_cov(pixel.x, item.src.x, item.src.x + item.src.z)
            * axis_cov(pixel.y, item.src.y, item.src.y + item.src.w);
        let coverage = clamp(outer - inner, 0.0, 1.0);
        return vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
    }
    if (!general && item.clip_count == 0u) {
        let p00 = vec2<f32>(pixel.x, pixel.y);
        let p10 = vec2<f32>(pixel.x + 1.0, pixel.y);
        let p01 = vec2<f32>(pixel.x, pixel.y + 1.0);
        let p11 = vec2<f32>(pixel.x + 1.0, pixel.y + 1.0);
        let outer = inside(p00, item.rect, item.radii) && inside(p10, item.rect, item.radii)
            && inside(p01, item.rect, item.radii) && inside(p11, item.rect, item.radii);
        let inner = inside(p00, item.src, inner_radii) && inside(p10, item.src, inner_radii)
            && inside(p01, item.src, inner_radii) && inside(p11, item.src, inner_radii);
        let inner_none = !inside(p00, item.src, inner_radii)
            && !inside(p10, item.src, inner_radii)
            && !inside(p01, item.src, inner_radii)
            && !inside(p11, item.src, inner_radii);
        if (outer && inner_none) {
            return item.color;
        }
        if (inner) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
    }
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (inside(sample, item.rect, item.radii)
                && !inside(sample, item.src, inner_radii)
                && clips_allow(sample, item)) {
                if (general) {
                    acc = acc + border_color(sample, item);
                } else {
                    acc = acc + item.color;
                }
            }
        }
    }
    return acc / 16.0;
}

fn segment_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let v = b - a;
    let len2 = dot(v, v);
    var t = 0.0;
    if (len2 > 0.0) {
        t = clamp(dot(p - a, v) / len2, 0.0, 1.0);
    }
    let nearest = a + v * t;
    return length(p - nearest);
}

fn line_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    let pixel = floor(p);
    let a = item.src.xy;
    let b = item.src.zw;
    let width = item.params.x;
    let style = u32(item.params.y);
    let half = width * 0.5;
    let delta = b - a;
    let len = length(delta);
    var u = vec2<f32>(1.0, 0.0);
    if (len > 0.0) {
        u = delta / len;
    }
    let perp = vec2<f32>(-u.y, u.x);
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (!clips_allow(sample, item)) {
                continue;
            }
            let relative = sample - a;
            let along = dot(relative, u);
            var cross = dot(relative, perp);
            var sample_x = sample.x;
            var sample_y = sample.y;
            let swing = select(0.0, width, style == 4u);
            if (swing > 0.0) {
                let off = swing * sin(6.28318530718 * along / (width * 4.0));
                sample_x = sample_x - off * perp.x;
                sample_y = sample_y - off * perp.y;
                cross = cross - off;
            }
            let limit = select(half, width * 1.5, style == 1u);
            if (segment_distance(vec2<f32>(sample_x, sample_y), a, b) > limit) {
                continue;
            }
            if (style == 2u || style == 3u) {
                let period = select(width * 2.0, width * 4.0, style == 3u);
                let painted = select(width, width * 3.0, style == 3u);
                let phase = along - floor(along / period) * period;
                if (phase >= painted) {
                    continue;
                }
            }
            if (style == 1u && abs(cross) < half) {
                continue;
            }
            acc = acc + item.color;
        }
    }
    return acc / 16.0;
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
    if (count == 1u) {
        return item.stop_colors[0];
    }
    let angle = item.params.x;
    let direction = vec2<f32>(sin(angle), -cos(angle));
    let r = item.rect;
    let length = max(r.z * abs(direction.x) + r.w * abs(direction.y), 0.001);
    let center = r.xy + r.zw * 0.5;
    let along = dot(p - center, direction);
    let t = clamp(along / length + 0.5, 0.0, 1.0);
    if (t <= item.stop_offsets[0].x) {
        return item.stop_colors[0];
    }
    if (t >= item.stop_offsets[count - 1u].x) {
        return item.stop_colors[count - 1u];
    }
    var lo = 1u;
    var hi = count - 1u;
    while (lo < hi) {
        let mid = (lo + hi) / 2u;
        if (t <= item.stop_offsets[mid].x) {
            hi = mid;
        } else {
            lo = mid + 1u;
        }
    }
    let next = lo;
    let previous = next - 1u;
    let previous_offset = item.stop_offsets[previous].x;
    let next_offset = item.stop_offsets[next].x;
    let k = clamp((t - previous_offset) / max(next_offset - previous_offset, 0.000001), 0.0, 1.0);
    return mix(item.stop_colors[previous], item.stop_colors[next], k);
}

fn nearest_quad(p: vec2<f32>, item: Item, d: vec4<f32>, s: vec4<f32>) -> vec4<f32> {
    if (p.x < d.x || p.y < d.y || p.x >= d.x + d.z || p.y >= d.y + d.w) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    if (!clips_allow(p, item)) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let fx = (p.x - d.x) / d.z;
    let fy = (p.y - d.y) / d.w;
    let tx = clamp(s.x + fx * s.z, s.x, s.x + s.z - 0.001);
    let ty = clamp(s.y + fy * s.w, s.y, s.y + s.w - 0.001);
    let texel = textureLoad(atlas, vec2<i32>(i32(tx), i32(ty)), 0i);
    if (item.kind == 2u) {
        let coverage = texel.a;
        return vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
    }
    return vec4<f32>(texel.rgb * texel.a, texel.a);
}

fn supersample_quad(p: vec2<f32>, item: Item, d: vec4<f32>, s: vec4<f32>) -> vec4<f32> {
    let pixel = floor(p);
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var sy = 0u; sy < 4u; sy = sy + 1u) {
        let py = pixel.y + (f32(sy) + 0.5) * 0.25;
        for (var sx = 0u; sx < 4u; sx = sx + 1u) {
            let px = pixel.x + (f32(sx) + 0.5) * 0.25;
            let sample = vec2<f32>(px, py);
            if (sample.x < d.x || sample.y < d.y || sample.x >= d.x + d.z || sample.y >= d.y + d.w
                || !clips_allow(sample, item)) {
                continue;
            }
            let fx = (sample.x - d.x) / d.z;
            let fy = (sample.y - d.y) / d.w;
            let tx = clamp(s.x + fx * s.z, s.x, s.x + s.z - 0.001);
            let ty = clamp(s.y + fy * s.w, s.y, s.y + s.w - 0.001);
            let texel = textureLoad(atlas, vec2<i32>(i32(tx), i32(ty)), 0i);
            acc = acc + vec4<f32>(texel.rgb * texel.a, texel.a);
        }
    }
    return acc / 16.0;
}

fn area_sample_quad(p: vec2<f32>, item: Item, d: vec4<f32>, s: vec4<f32>) -> vec4<f32> {
    let pixel = floor(p);
    let left = max(pixel.x, d.x);
    let right = min(pixel.x + 1.0, d.x + d.z);
    let top = max(pixel.y, d.y);
    let bottom = min(pixel.y + 1.0, d.y + d.w);
    if (left >= right || top >= bottom) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let sx0 = s.x + (left - d.x) / d.z * s.z;
    let sx1 = s.x + (right - d.x) / d.z * s.z;
    let sy0 = s.y + (top - d.y) / d.w * s.w;
    let sy1 = s.y + (bottom - d.y) / d.w * s.w;
    let tx0 = i32(floor(sx0));
    let tx1 = i32(ceil(sx1) - 1.0);
    let ty0 = i32(floor(sy0));
    let ty1 = i32(ceil(sy1) - 1.0);
    if (tx1 < tx0 || ty1 < ty0 || tx1 - tx0 >= 4 || ty1 - ty0 >= 4) {
        return supersample_quad(p, item, d, s);
    }
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var total = 0.0;
    for (var row = 0u; row < 4u; row = row + 1u) {
        let sy = floor(sy0) + f32(row);
        if (sy > f32(ty1)) {
            continue;
        }
        let oy = min(sy + 1.0, sy1) - max(sy, sy0);
        if (oy <= 0.0) {
            continue;
        }
        for (var col = 0u; col < 4u; col = col + 1u) {
            let sx = floor(sx0) + f32(col);
            if (sx > f32(tx1)) {
                continue;
            }
            let ox = min(sx + 1.0, sx1) - max(sx, sx0);
            if (ox <= 0.0) {
                continue;
            }
            let weight = ox * oy;
            let tx = tx0 + i32(col);
            let ty = ty0 + i32(row);
            let texel = textureLoad(atlas, vec2<i32>(tx, ty), 0i);
            let ink = vec4<f32>(texel.rgb * texel.a, texel.a);
            acc = acc + ink * weight;
            total = total + weight;
        }
    }
    if (total > 0.0) {
        return acc / total;
    }
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}

fn sample_quad(p: vec2<f32>, item: Item, d: vec4<f32>, s: vec4<f32>) -> vec4<f32> {
    if (item.kind == 3u && (u32(item.params.z) & 1u) != 0u) {
        if (p.x < d.x || p.y < d.y || p.x >= d.x + d.z || p.y >= d.y + d.w
            || !clips_allow(p, item)) {
            return vec4<f32>(0.0, 0.0, 0.0, 0.0);
        }
        return area_sample_quad(p, item, d, s);
    }
    return nearest_quad(p, item, d, s);
}

fn textured_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    return sample_quad(p, item, item.rect, item.src);
}

fn text_run_pixel(p: vec2<f32>, item: Item) -> vec4<f32> {
    let first = u32(item.params.x);
    let count = u32(item.params.y);
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    for (var j = 0u; j < count; j = j + 1u) {
        let quad = quads[first + j];
        let ink = sample_quad(p, item, quad.dst, quad.src);
        acc = ink + acc * (1.0 - ink.a);
    }
    return acc;
}

fn over(dst: vec4<f32>, src: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - src.a);
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    let p = input.position.xy;
    var draw_p = p;
    var acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var saved_acc = array<vec4<f32>, 4>(
        vec4<f32>(0.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 0.0),
    );
    var saved_alpha = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    var saved_p = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var group_depth = 0u;
    for (var j = 0u; j < tile.index_count; j = j + 1u) {
        let item = commands[indices[tile.index_offset + j]];
        if (item.kind == 6u) {
            if (group_depth < 4u) {
                saved_acc[group_depth] = acc;
                saved_alpha[group_depth] = item.params.x;
                saved_p[group_depth] = draw_p;
                acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
                group_depth = group_depth + 1u;
            }
            continue;
        } else if (item.kind == 8u) {
            if (group_depth < 4u) {
                let a = item.params.x;
                let b = item.params.y;
                let c = item.params.z;
                let d = item.params.w;
                let tx = item.stop_offsets[0].x;
                let ty = item.stop_offsets[0].y;
                let det = a * d - b * c;
                saved_acc[group_depth] = acc;
                saved_alpha[group_depth] = 0.0;
                saved_p[group_depth] = draw_p;
                acc = vec4<f32>(0.0, 0.0, 0.0, 0.0);
                if (abs(det) < 0.000001) {
                    draw_p = vec2<f32>(-1000000.0, -1000000.0);
                } else {
                    let dx = draw_p.x - tx;
                    let dy = draw_p.y - ty;
                    draw_p = vec2<f32>((d * dx - c * dy) / det, (-b * dx + a * dy) / det);
                }
                group_depth = group_depth + 1u;
            }
            continue;
        } else if (item.kind == 7u || item.kind == 9u) {
            if (group_depth > 0u) {
                let is_opacity = item.kind == 7u;
                group_depth = group_depth - 1u;
                let group = acc;
                acc = saved_acc[group_depth];
                draw_p = saved_p[group_depth];
                if (is_opacity) {
                    acc = over(acc, group * saved_alpha[group_depth]);
                } else {
                    acc = over(acc, group);
                }
            }
            continue;
        }
        if (item.kind == 0u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            var coverage = rectangular_fill(draw_p, item);
            if ((u32(item.params.z) & 1u) != 0u) {
                coverage = sampled_fill(draw_p, item);
            }
            let src = vec4<f32>(item.color.rgb * coverage, item.color.a * coverage);
            acc = over(acc, src);
        } else if (item.kind == 1u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, sampled_gradient(draw_p, item));
        } else if (item.kind == 4u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, shadow_pixel(draw_p, item));
        } else if (item.kind == 5u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, border_pixel(draw_p, item));
        } else if (item.kind == 2u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, text_run_pixel(draw_p, item));
        } else if (item.kind == 3u) {
            acc = over(acc, textured_pixel(draw_p, item));
        } else if (item.kind == 10u) {
            let r = item.rect;
            if (draw_p.x < r.x - 1.0 || draw_p.y < r.y - 1.0 || draw_p.x > r.x + r.z + 1.0 || draw_p.y > r.y + r.w + 1.0) {
                continue;
            }
            acc = over(acc, line_pixel(draw_p, item));
        }
    }
    return acc;
}


fn sampled_gradient(p: vec2<f32>, item: Item) -> vec4<f32> {
    let pixel = floor(p);
    let square = item.radii.x == 0.0 && item.radii.y == 0.0
        && item.radii.z == 0.0 && item.radii.w == 0.0;
    if (square && item.clip_count == 0u) {
        let r = item.rect;
        let coverage = axis_cov(pixel.x, r.x, r.x + r.z)
            * axis_cov(pixel.y, r.y, r.y + r.w);
        let color = gradient_color(item, p);
        return vec4<f32>(color.rgb * coverage, color.a * coverage);
    }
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
