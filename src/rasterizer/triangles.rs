use super::*;
use crate::{CoordinateMode, YAxisDirection};

#[cfg(feature = "micromath")]
use micromath::F32Ext;

/// A rasterizer that produces filled triangles.
#[derive(Copy, Clone, Debug, Default)]
pub struct Triangles;

impl Rasterizer for Triangles {
    type Config = CullMode;

    #[inline]
    unsafe fn rasterize<V, I, B>(
        &self,
        mut vertices: I,
        _principal_x: bool,
        coords: CoordinateMode,
        cull_mode: CullMode,
        mut blitter: B,
    ) where
        V: Clone + WeightedSum,
        I: Iterator<Item = ([f32; 4], V)>,
        B: Blitter<V>,
    {
        let tgt_size = blitter.target_size();
        let tgt_min = blitter.target_min();
        let tgt_max = blitter.target_max();

        let cull_dir = match cull_mode {
            CullMode::None => None,
            CullMode::Back => Some(1.0),
            CullMode::Front => Some(-1.0),
        };

        let flip = match coords.y_axis_direction {
            YAxisDirection::Down => [1.0f32, 1.0],
            YAxisDirection::Up => [1.0f32, -1.0],
        };

        let [size_x, size_y] = tgt_size.map(|e| e as f32);

        let to_ndc = [
            [2.0 / size_x, 0.0, -1.0],
            [0.0, -2.0 / size_y, 1.0],
            [0.0, 0.0, 1.0],
        ];

        let verts_hom_out = core::iter::from_fn(move || {
            Some([vertices.next()?, vertices.next()?, vertices.next()?])
        });

        verts_hom_out.for_each(|verts_hom_out: [([f32; 4], V); 3]| {
            blitter.begin_primitive();

            // Calculate vertex shader outputs and vertex homogeneous coordinates
            let verts_hom = [verts_hom_out[0].0, verts_hom_out[1].0, verts_hom_out[2].0];
            let verts_out = verts_hom_out.map(|(_, v)| v);

            let verts_hom = verts_hom.map(|[a0, a1, a2, a3]| [a0 * flip[0], a1 * flip[1], a2, a3]);

            // Convert homogenous to euclidean coordinates
            let verts_euc = verts_hom.map(|[a0, a1, a2, a3]| [a0 / a3, a1 / a3, a2 / a3]);

            // Calculate winding direction to determine culling behaviour
            let winding = cross(
                sub(verts_euc[1], verts_euc[0]),
                sub(verts_euc[2], verts_euc[0]),
            )[2];

            // Culling and correcting for winding
            let (verts_hom, verts_euc, verts_out) = if cull_dir
                .map(|cull_dir| winding * cull_dir < 0.0)
                .unwrap_or(false)
            {
                return; // Cull the triangle
            } else if winding >= 0.0 {
                // Reverse vertex order
                (rev(verts_hom), rev(verts_euc), rev(verts_out))
            } else {
                (verts_hom, verts_euc, verts_out)
            };

            // Create a matrix that allows conversion between screen coordinates and interpolation weights
            let coords_to_weights = {
                let [a, b, c] = [verts_hom[0], verts_hom[1], verts_hom[2]];
                let c = [c[0], c[1], c[3]];
                let ca = sub([a[0], a[1], a[3]], c);
                let cb = sub([b[0], b[1], b[3]], c);
                let n = cross(ca, cb);
                let rec_det = if magnitude_squared(n) > 0.0 {
                    1.0 / dot(n, c).min(-core::f32::EPSILON)
                } else {
                    1.0
                };

                matmul(
                    [cross(cb, c), cross(c, ca), n].map(|v| v.map(|e| e * rec_det)),
                    to_ndc,
                )
            };

            // Ensure we didn't accidentally end up with infinities or NaNs
            debug_assert!(coords_to_weights
                .iter()
                .all(|v| v.iter().all(|e| e.is_finite())));

            // Convert vertex coordinates to screen space
            let verts_screen = verts_euc
                .map(|[a0, a1, _a2]| [size_x * (a0 * 0.5 + 0.5), size_y * (a1 * -0.5 + 0.5)]);

            // Calculate the triangle bounds as a bounding box
            let screen_min = tgt_min.map(|e| e as usize);
            let screen_max = tgt_max.map(|e| e as usize);
            let bounds_clamped_min = [
                ((verts_screen[0][0]
                    .min(verts_screen[1][0])
                    .min(verts_screen[2][0])
                    + 0.) as usize)
                    .clamp(screen_min[0], screen_max[0]),
                ((verts_screen[0][1]
                    .min(verts_screen[1][1])
                    .min(verts_screen[2][1])
                    + 0.) as usize)
                    .clamp(screen_min[1], screen_max[1]),
            ];
            let bounds_clamped_max = [
                ((verts_screen[0][0]
                    .max(verts_screen[1][0])
                    .max(verts_screen[2][0])
                    + 1.) as usize)
                    .clamp(screen_min[0], screen_max[0]),
                ((verts_screen[0][1]
                    .max(verts_screen[1][1])
                    .max(verts_screen[2][1])
                    + 1.) as usize)
                    .clamp(screen_min[1], screen_max[1]),
            ];

            // Extract exact barycentric origin and per-pixel derivatives from columns of `coords_to_weights`
            let w_hom_origin = [
                coords_to_weights[0][2],
                coords_to_weights[1][2],
                coords_to_weights[2][2],
            ];
            let w_hom_dx = [
                coords_to_weights[0][0],
                coords_to_weights[1][0],
                coords_to_weights[2][0],
            ];
            let w_hom_dy = [
                coords_to_weights[0][1],
                coords_to_weights[1][1],
                coords_to_weights[2][1],
            ];

            if bounds_clamped_min[0] >= bounds_clamped_max[0]
                || bounds_clamped_min[1] >= bounds_clamped_max[1]
            {
                return;
            }

            if let [true, true, true] = verts_euc.map(|v| coords.passes_z_clip(v[2])) {
                rasterize::<_, _, true>(
                    coords.clone(),
                    bounds_clamped_min,
                    bounds_clamped_max,
                    verts_screen,
                    verts_hom,
                    w_hom_origin,
                    w_hom_dx,
                    w_hom_dy,
                    verts_out,
                    &mut blitter,
                );
            } else {
                rasterize::<_, _, false>(
                    coords.clone(),
                    bounds_clamped_min,
                    bounds_clamped_max,
                    verts_screen,
                    verts_hom,
                    w_hom_origin,
                    w_hom_dx,
                    w_hom_dy,
                    verts_out,
                    &mut blitter,
                );
            }

            // Iterate over fragment candidates within the triangle's bounding box
            #[inline]
            unsafe fn rasterize<
                V: Clone + WeightedSum,
                B: Blitter<V>,
                const NO_VERTS_CLIPPED: bool,
            >(
                coords: CoordinateMode,
                bounds_clamped_min: [usize; 2],
                bounds_clamped_max: [usize; 2],
                verts_screen: [[f32; 2]; 3],
                verts_hom: [[f32; 4]; 3],
                w_hom_origin: [f32; 3],
                w_hom_dx: [f32; 3],
                w_hom_dy: [f32; 3],
                verts_out: [V; 3],
                blitter: &mut B,
            ) {
                let min_x = bounds_clamped_min[0];
                let max_x = bounds_clamped_max[0];
                let min_y = bounds_clamped_min[1];
                let max_y = bounds_clamped_max[1];
                let extent_x = max_x - min_x;
                let extent_y = max_y - min_y;
                let verts_z = [verts_hom[0][2], verts_hom[1][2], verts_hom[2][2]];

                let area = extent_x.saturating_mul(extent_y);

                if area < 128 {
                    // Small-triangle fast path: avoid per-edge reciprocals.
                    let mut row_w = add(
                        add(w_hom_origin, w_hom_dy.map(|e| e * min_y as f32)),
                        w_hom_dx.map(|e| e * min_x as f32),
                    );
                    for y in min_y..max_y {
                        let y_f = y as f32;
                        let mut w_hom = row_w;

                        for x in min_x..max_x {
                            let w2 = w_hom[2] - w_hom[0] - w_hom[1];

                            if w_hom[0] >= 0.0 && w_hom[1] >= 0.0 && w2 >= 0.0 {
                                let w_unbalanced = [w_hom[0], w_hom[1], w2];
                                let z = dot(verts_z, w_unbalanced);

                                if (NO_VERTS_CLIPPED || coords.passes_z_clip(z))
                                    && blitter.test_fragment(x, y, z)
                                {
                                    let (fx, fy) = (x as f32, y_f);
                                    let get_v_data = |px: f32, py: f32| {
                                        let (wh, wu) = if px == fx && py == fy {
                                            (w_hom, w_unbalanced)
                                        } else {
                                            let wh = add(
                                                add(w_hom_origin, w_hom_dy.map(|e| e * py)),
                                                w_hom_dx.map(|e| e * px),
                                            );
                                            (wh, [wh[0], wh[1], wh[2] - wh[0] - wh[1]])
                                        };
                                        let r = wh[2].recip();
                                        let w = wu.map(|e| e * r);

                                        V::weighted_sum3(
                                            verts_out[0].clone(),
                                            verts_out[1].clone(),
                                            verts_out[2].clone(),
                                            w[0],
                                            w[1],
                                            w[2],
                                        )
                                    };

                                    blitter.emit_fragment(x, y, get_v_data, z);
                                }
                            }

                            w_hom = add(w_hom, w_hom_dx);
                        }
                        row_w = add(row_w, w_hom_dy);
                    }
                } else if area < 1024 {
                    // Medium-triangle path: vertex-sorted scanline bounds with hoisted slopes.
                    let min_sy = verts_screen[0][1]
                        .min(verts_screen[1][1])
                        .min(verts_screen[2][1]);
                    let verts_by_y = if verts_screen[0][1] == min_sy {
                        if verts_screen[1][1] < verts_screen[2][1] {
                            [verts_screen[0], verts_screen[1], verts_screen[2]]
                        } else {
                            [verts_screen[0], verts_screen[2], verts_screen[1]]
                        }
                    } else if verts_screen[1][1] == min_sy {
                        if verts_screen[0][1] < verts_screen[2][1] {
                            [verts_screen[1], verts_screen[0], verts_screen[2]]
                        } else {
                            [verts_screen[1], verts_screen[2], verts_screen[0]]
                        }
                    } else if verts_screen[0][1] < verts_screen[1][1] {
                        [verts_screen[2], verts_screen[0], verts_screen[1]]
                    } else {
                        [verts_screen[2], verts_screen[1], verts_screen[0]]
                    };
                    let [a, b, c] = verts_by_y;
                    let slope_ac = (c[0] - a[0]) / (c[1] - a[1]);
                    let slope_ab = (b[0] - a[0]) / (b[1] - a[1]);
                    let slope_bc = (c[0] - b[0]) / (c[1] - b[1]);
                    let min_x_f = min_x as f32;
                    let max_x_f = max_x as f32;

                    for y in min_y..max_y {
                        let y_f = y as f32;
                        let ac = a[0] + (y_f - a[1]) * slope_ac;
                        let row_bounds = if y_f < b[1] {
                            let ab = a[0] + (y_f - a[1]) * slope_ab;
                            [ab.min(ac), ab.max(ac)]
                        } else {
                            let bc = b[0] + (y_f - b[1]) * slope_bc;
                            [bc.min(ac), bc.max(ac)]
                        };
                        let left = row_bounds[0].floor();
                        let right = row_bounds[1].ceil();
                        let x0 = if left >= min_x_f && left < max_x_f {
                            left as usize
                        } else {
                            min_x
                        };
                        let x1 = if right >= min_x_f && right < max_x_f {
                            right as usize
                        } else {
                            max_x
                        };

                        let mut w_hom = add(
                            add(w_hom_origin, w_hom_dy.map(|e| e * y_f)),
                            w_hom_dx.map(|e| e * x0 as f32),
                        );

                        for x in x0..x1 {
                            let w2 = w_hom[2] - w_hom[0] - w_hom[1];

                            if w_hom[0] >= 0.0 && w_hom[1] >= 0.0 && w2 >= 0.0 {
                                let w_unbalanced = [w_hom[0], w_hom[1], w2];
                                let z = dot(verts_z, w_unbalanced);

                                if (NO_VERTS_CLIPPED || coords.passes_z_clip(z))
                                    && blitter.test_fragment(x, y, z)
                                {
                                    let (fx, fy) = (x as f32, y_f);
                                    let get_v_data = |px: f32, py: f32| {
                                        let (wh, wu) = if px == fx && py == fy {
                                            (w_hom, w_unbalanced)
                                        } else {
                                            let wh = add(
                                                add(w_hom_origin, w_hom_dy.map(|e| e * py)),
                                                w_hom_dx.map(|e| e * px),
                                            );
                                            (wh, [wh[0], wh[1], wh[2] - wh[0] - wh[1]])
                                        };
                                        let r = wh[2].recip();
                                        let w = wu.map(|e| e * r);

                                        V::weighted_sum3(
                                            verts_out[0].clone(),
                                            verts_out[1].clone(),
                                            verts_out[2].clone(),
                                            w[0],
                                            w[1],
                                            w[2],
                                        )
                                    };

                                    blitter.emit_fragment(x, y, get_v_data, z);
                                }
                            }

                            w_hom = add(w_hom, w_hom_dx);
                        }
                    }
                } else {
                    // Large-triangle path: clip each scanline directly against the three
                    // linear barycentric half-spaces so the inner pixel loop needs no edge tests.
                    let w2_orig = w_hom_origin[2] - w_hom_origin[0] - w_hom_origin[1];
                    let w2_dx = w_hom_dx[2] - w_hom_dx[0] - w_hom_dx[1];
                    let w2_dy = w_hom_dy[2] - w_hom_dy[0] - w_hom_dy[1];
                    let inv_dw0 = w_hom_dx[0].recip();
                    let inv_dw1 = w_hom_dx[1].recip();
                    let inv_dw2 = w2_dx.recip();
                    let dz_dx = dot(verts_z, [w_hom_dx[0], w_hom_dx[1], w2_dx]);
                    let min_x_f = min_x as f32;
                    let max_x_f = (max_x - 1) as f32;

                    for y in min_y..max_y {
                        let y_f = y as f32;
                        let wr0 = w_hom_origin[0] + w_hom_dy[0] * y_f;
                        let wr1 = w_hom_origin[1] + w_hom_dy[1] * y_f;
                        let whr2 = w_hom_origin[2] + w_hom_dy[2] * y_f;
                        let wr2 = w2_orig + w2_dy * y_f;
                        let mut lo = min_x_f;
                        let mut hi = max_x_f;
                        if !clip_edge_span(wr0, w_hom_dx[0], inv_dw0, &mut lo, &mut hi)
                            || !clip_edge_span(wr1, w_hom_dx[1], inv_dw1, &mut lo, &mut hi)
                            || !clip_edge_span(wr2, w2_dx, inv_dw2, &mut lo, &mut hi)
                        {
                            continue;
                        }

                        // Widen by 1 pixel so exact boundary tests handle rounding.
                        let lo_c = if lo.is_finite() {
                            lo.floor().clamp(min_x_f, max_x_f)
                        } else {
                            min_x_f
                        };
                        let hi_c = if hi.is_finite() {
                            hi.ceil().clamp(min_x_f, max_x_f)
                        } else {
                            max_x_f
                        };
                        let x_lo = (lo_c as usize).saturating_sub(1).max(min_x);
                        let x_hi = (hi_c as usize).saturating_add(2).min(max_x);
                        if x_lo >= x_hi {
                            continue;
                        }

                        if x_hi - x_lo <= 16 {
                            let x0_f = x_lo as f32;
                            let mut w0 = wr0 + w_hom_dx[0] * x0_f;
                            let mut w1 = wr1 + w_hom_dx[1] * x0_f;
                            let mut wh2 = whr2 + w_hom_dx[2] * x0_f;
                            for x in x_lo..x_hi {
                                let w2 = wh2 - w0 - w1;
                                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                                    let z = dot(verts_z, [w0, w1, w2]);
                                    if (NO_VERTS_CLIPPED || coords.passes_z_clip(z))
                                        && blitter.test_fragment(x, y, z)
                                    {
                                        let (fx, fy) = (x as f32, y_f);
                                        let get_v_data = |px: f32, py: f32| {
                                            let (cw0, cw1, cwh2, cw2) = if px == fx && py == fy {
                                                (w0, w1, wh2, w2)
                                            } else {
                                                let wh = add(
                                                    add(w_hom_origin, w_hom_dy.map(|e| e * py)),
                                                    w_hom_dx.map(|e| e * px),
                                                );
                                                (wh[0], wh[1], wh[2], wh[2] - wh[0] - wh[1])
                                            };
                                            let r = cwh2.recip();
                                            V::weighted_sum3(
                                                verts_out[0].clone(),
                                                verts_out[1].clone(),
                                                verts_out[2].clone(),
                                                cw0 * r,
                                                cw1 * r,
                                                cw2 * r,
                                            )
                                        };
                                        blitter.emit_fragment(x, y, get_v_data, z);
                                    }
                                }
                                w0 += w_hom_dx[0];
                                w1 += w_hom_dx[1];
                                wh2 += w_hom_dx[2];
                            }
                        } else {
                            let mut x_start = x_lo;
                            while x_start < x_hi {
                                let xf = x_start as f32;
                                let w0 = wr0 + w_hom_dx[0] * xf;
                                let w1 = wr1 + w_hom_dx[1] * xf;
                                let wh2 = whr2 + w_hom_dx[2] * xf;
                                if w0 >= 0.0 && w1 >= 0.0 && wh2 - w0 - w1 >= 0.0 {
                                    break;
                                }
                                x_start += 1;
                            }
                            if x_start >= x_hi {
                                continue;
                            }
                            let mut x_end = x_hi;
                            while x_end > x_start {
                                let xf = (x_end - 1) as f32;
                                let w0 = wr0 + w_hom_dx[0] * xf;
                                let w1 = wr1 + w_hom_dx[1] * xf;
                                let wh2 = whr2 + w_hom_dx[2] * xf;
                                if w0 >= 0.0 && w1 >= 0.0 && wh2 - w0 - w1 >= 0.0 {
                                    break;
                                }
                                x_end -= 1;
                            }

                            let x0_f = x_start as f32;
                            let w0_s = wr0 + w_hom_dx[0] * x0_f;
                            let w1_s = wr1 + w_hom_dx[1] * x0_f;
                            let wh2_s = whr2 + w_hom_dx[2] * x0_f;
                            let z_s = dot(verts_z, [w0_s, w1_s, wh2_s - w0_s - w1_s]);

                            for (i, x) in (x_start..x_end).enumerate() {
                                let z = z_s + dz_dx * i as f32;

                                if (NO_VERTS_CLIPPED || coords.passes_z_clip(z))
                                    && blitter.test_fragment(x, y, z)
                                {
                                    let (fx, fy) = (x as f32, y_f);
                                    let get_v_data = |px: f32, py: f32| {
                                        let (w0, w1, wh2) = if px == fx && py == fy {
                                            (
                                                wr0 + w_hom_dx[0] * fx,
                                                wr1 + w_hom_dx[1] * fx,
                                                whr2 + w_hom_dx[2] * fx,
                                            )
                                        } else {
                                            let wh = add(
                                                add(w_hom_origin, w_hom_dy.map(|e| e * py)),
                                                w_hom_dx.map(|e| e * px),
                                            );
                                            (wh[0], wh[1], wh[2])
                                        };
                                        let w2 = wh2 - w0 - w1;
                                        let r = wh2.recip();
                                        let w = [w0 * r, w1 * r, w2 * r];

                                        V::weighted_sum3(
                                            verts_out[0].clone(),
                                            verts_out[1].clone(),
                                            verts_out[2].clone(),
                                            w[0],
                                            w[1],
                                            w[2],
                                        )
                                    };

                                    blitter.emit_fragment(x, y, get_v_data, z);
                                }
                            }
                        }
                    }
                }
            }
        });
    }
}

fn cross([a0, a1, a2]: [f32; 3], [b0, b1, b2]: [f32; 3]) -> [f32; 3] {
    [
        a1 * b2 - a2 * b1, // x-component
        a2 * b0 - a0 * b2, // y-component
        a0 * b1 - a1 * b0, // z-component
    ]
}

fn sub([a0, a1, a2]: [f32; 3], [b0, b1, b2]: [f32; 3]) -> [f32; 3] {
    [
        a0 - b0, // x-component
        a1 - b1, // y-component
        a2 - b2, // z-component
    ]
}

fn add([a0, a1, a2]: [f32; 3], [b0, b1, b2]: [f32; 3]) -> [f32; 3] {
    [
        a0 + b0, // x-component
        a1 + b1, // y-component
        a2 + b2, // z-component
    ]
}

fn dot([a0, a1, a2]: [f32; 3], [b0, b1, b2]: [f32; 3]) -> f32 {
    a0 * b0 + a1 * b1 + a2 * b2
}

fn rev<T>([a0, a1, a2]: [T; 3]) -> [T; 3] {
    [a2, a1, a0]
}

fn magnitude_squared([v0, v1, v2]: [f32; 3]) -> f32 {
    v0 * v0 + v1 * v1 + v2 * v2
}

fn matmul(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut result = [[0.0; 3]; 3]; // Initialize a 3x3 matrix to store the result

    for i in 0..3 {
        for j in 0..3 {
            result[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }

    result
}

#[inline(always)]
fn clip_edge_span(w_row: f32, dw: f32, inv_dw: f32, lo: &mut f32, hi: &mut f32) -> bool {
    if dw > 0.0 {
        let x = -w_row * inv_dw;
        if x > *lo {
            *lo = x;
        }
    } else if dw < 0.0 {
        let x = -w_row * inv_dw;
        if x < *hi {
            *hi = x;
        }
    } else if w_row < 0.0 {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use crate::{
        AaMode, Buffer2d, CoordinateMode, CullMode, DepthMode, Pipeline, TriangleList, Unit,
    };

    struct ColorTri {
        cull: CullMode,
        coords: CoordinateMode,
        aa: AaMode,
    }

    impl<'r> Pipeline<'r> for ColorTri {
        type Vertex = ([f32; 4], f32);
        type VertexData = f32;
        type Primitives = TriangleList;
        type Fragment = f32;
        type Pixel = f32;

        fn rasterizer_config(&self) -> CullMode {
            self.cull
        }

        fn coordinate_mode(&self) -> CoordinateMode {
            self.coords.clone()
        }

        fn aa_mode(&self) -> AaMode {
            self.aa
        }

        fn depth_mode(&self) -> DepthMode {
            DepthMode::LESS_WRITE
        }

        fn vertex(&self, &(pos, attr): &Self::Vertex) -> ([f32; 4], Self::VertexData) {
            (pos, attr)
        }

        fn fragment(&self, attr: Self::VertexData) -> Self::Fragment {
            attr
        }

        fn blend(&self, _old: Self::Pixel, new: Self::Fragment) -> Self::Pixel {
            new
        }
    }

    struct DepthOnlyTri;

    impl<'r> Pipeline<'r> for DepthOnlyTri {
        type Vertex = [f32; 4];
        type VertexData = Unit;
        type Primitives = TriangleList;
        type Fragment = Unit;
        type Pixel = u32;

        fn depth_mode(&self) -> DepthMode {
            DepthMode::LESS_WRITE
        }

        fn rasterizer_config(&self) -> CullMode {
            CullMode::None
        }

        fn vertex(&self, &pos: &Self::Vertex) -> ([f32; 4], Self::VertexData) {
            (pos, Unit)
        }

        fn fragment(&self, _: Self::VertexData) -> Self::Fragment {
            Unit
        }

        fn blend(&self, _old: Self::Pixel, _: Self::Fragment) -> Self::Pixel {
            1
        }
    }

    #[test]
    fn large_triangle_perspective_and_depth_occlusion() {
        let w = 256usize;
        let h = 256usize;
        let mut color = Buffer2d::fill([w, h], -1.0f32);
        let mut depth = Buffer2d::fill([w, h], 1.0f32);

        // Two overlapping large triangles (bbox area >> 128) with differing w.
        let verts = [
            // Farther triangle (z = 0.7), value 2.0
            ([-0.8, -0.8, 0.7, 1.0], 2.0),
            ([0.8, -0.8, 0.7, 1.0], 2.0),
            ([0.0, 0.8, 0.7, 1.0], 2.0),
            // Closer perspective triangle (z = 0.3), attribute varies 0..1 across vertices
            ([-0.6 * 1.0, -0.6 * 1.0, 0.3 * 1.0, 1.0], 0.0),
            ([0.6 * 2.0, -0.6 * 2.0, 0.3 * 2.0, 2.0], 1.0),
            ([0.0 * 1.5, 0.6 * 1.5, 0.3 * 1.5, 1.5], 0.5),
        ];

        ColorTri {
            cull: CullMode::None,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::None,
        }
        .render(&verts, &mut color, &mut depth);

        // Center pixel (128, 128) must hit the closer triangle with depth ~ 0.3.
        let center_c = color.raw()[128 * w + 128];
        let center_d = depth.raw()[128 * w + 128];
        assert!((center_d - 0.3).abs() < 1e-4, "center_d={center_d}");
        assert!(center_c > 0.0 && center_c < 1.0, "center_c={center_c}");
        // Upper apex of farther triangle (128, 40) must not be occluded by closer triangle.
        assert_eq!(color.raw()[40 * w + 128], 2.0);
        // Outside both triangles must stay untouched.
        assert_eq!(color.raw()[0], -1.0);
    }

    #[test]
    fn small_triangle_and_cull_modes() {
        let w = 256usize;
        let h = 256usize;
        let verts = [
            ([0.0, 0.0, 0.5, 1.0], 1.0),
            ([0.05, 0.0, 0.5, 1.0], 1.0),
            ([0.0, 0.05, 0.5, 1.0], 1.0),
        ];

        let mut c_none = Buffer2d::fill([w, h], 0.0f32);
        let mut d_none = Buffer2d::fill([w, h], 1.0f32);
        ColorTri {
            cull: CullMode::None,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::None,
        }
        .render(&verts, &mut c_none, &mut d_none);
        let hits_none = c_none.raw().iter().filter(|&&v| v > 0.0).count();
        assert!(hits_none > 0);

        let mut c_back = Buffer2d::fill([w, h], 0.0f32);
        let mut d_back = Buffer2d::fill([w, h], 1.0f32);
        ColorTri {
            cull: CullMode::Back,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::None,
        }
        .render(&verts, &mut c_back, &mut d_back);
        let hits_back = c_back.raw().iter().filter(|&&v| v > 0.0).count();

        let mut c_front = Buffer2d::fill([w, h], 0.0f32);
        let mut d_front = Buffer2d::fill([w, h], 1.0f32);
        ColorTri {
            cull: CullMode::Front,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::None,
        }
        .render(&verts, &mut c_front, &mut d_front);
        let hits_front = c_front.raw().iter().filter(|&&v| v > 0.0).count();

        assert_eq!(hits_back + hits_front, hits_none);
        assert!(hits_back == 0 || hits_front == 0);
    }

    #[test]
    fn degenerate_offscreen_and_clipped_triangles() {
        let w = 256usize;
        let h = 256usize;
        let mut color = Buffer2d::fill([w, h], 0u32);
        let mut depth = Buffer2d::fill([w, h], 1.0f32);

        let verts = [
            // Zero-area collinear triangle
            [0.0, 0.0, 0.5, 1.0],
            [0.5, 0.0, 0.5, 1.0],
            [1.0, 0.0, 0.5, 1.0],
            // Fully off-screen triangle
            [5.0, 5.0, 0.5, 1.0],
            [6.0, 5.0, 0.5, 1.0],
            [5.5, 6.0, 0.5, 1.0],
            // Straddling screen bounds and z-clip boundary (half behind z=0)
            [-1.5, -1.5, -0.5, 1.0],
            [1.5, -1.5, 0.5, 1.0],
            [0.0, 1.5, 0.5, 1.0],
        ];

        DepthOnlyTri.render(&verts, &mut color, &mut depth);
        let hits = color.raw().iter().filter(|&&v| v == 1).count();
        assert!(hits > 0 && hits < w * h);
        assert!(depth.raw().iter().all(|&z| (0.0..=1.0).contains(&z)));
    }

    #[test]
    fn msaa_evaluates_neighbor_sample_weights() {
        let w = 256usize;
        let h = 256usize;
        let mut color = Buffer2d::fill([w, h], -1.0f32);
        let mut depth = Buffer2d::fill([w, h], 1.0f32);

        let verts = [
            ([-0.9, -0.9, 0.5, 1.0], 0.0),
            ([0.9, -0.9, 0.5, 1.0], 1.0),
            ([0.0, 0.9, 0.5, 1.0], 0.5),
        ];

        ColorTri {
            cull: CullMode::None,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::Msaa { level: 1 },
        }
        .render(&verts, &mut color, &mut depth);

        let left = color.raw()[160 * w + 80];
        let right = color.raw()[160 * w + 176];
        assert!(left > 0.0 && right > left && right < 1.0);
    }

    #[test]
    fn perspective_interpolation_matches_f64_reference() {
        let w = 256usize;
        let h = 256usize;
        let mut color = Buffer2d::fill([w, h], -1.0f32);
        let mut depth = Buffer2d::fill([w, h], 1.0f32);

        let v0 = ([-0.7f32 * 1.0, -0.6 * 1.0, 0.2 * 1.0, 1.0], 0.1f32);
        let v1 = ([0.8f32 * 2.5, -0.5 * 2.5, 0.6 * 2.5, 2.5], 0.9f32);
        let v2 = ([-0.1f32 * 1.7, 0.8 * 1.7, 0.4 * 1.7, 1.7], 0.4f32);

        ColorTri {
            cull: CullMode::None,
            coords: CoordinateMode::VULKAN,
            aa: AaMode::None,
        }
        .render(&[v0, v1, v2], &mut color, &mut depth);

        // Check an interior sample (128, 150) against an independent f64 homogeneous barycentric solve.
        let sx = 128usize;
        let sy = 150usize;
        let p = [v0.0, v1.0, v2.0].map(|q| q.map(|e| e as f64));
        let attr = [v0.1 as f64, v1.1 as f64, v2.1 as f64];
        let ndc_x = 2.0 * sx as f64 / w as f64 - 1.0;
        let ndc_y = -2.0 * sy as f64 / h as f64 + 1.0;
        let c = [p[2][0], p[2][1], p[2][3]];
        let ca = [p[0][0] - c[0], p[0][1] - c[1], p[0][3] - c[2]];
        let cb = [p[1][0] - c[0], p[1][1] - c[1], p[1][3] - c[2]];
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let n = cross(ca, cb);
        let det = dot(n, c);
        let r0 = cross(cb, c);
        let r1 = cross(c, ca);
        let q = [ndc_x, ndc_y, 1.0];
        let wh0 = dot(r0, q) / det;
        let wh1 = dot(r1, q) / det;
        let wh2 = dot(n, q) / det;
        let w2 = wh2 - wh0 - wh1;
        let expected_c = (attr[0] * wh0 + attr[1] * wh1 + attr[2] * w2) / wh2;
        let expected_z = p[0][2] * wh0 + p[1][2] * wh1 + p[2][2] * w2;

        let got_c = color.raw()[sy * w + sx] as f64;
        let got_z = depth.raw()[sy * w + sx] as f64;
        assert!(
            (got_c - expected_c).abs() < 1e-5,
            "got_c={got_c} expected_c={expected_c}"
        );
        assert!(
            (got_z - expected_z).abs() < 1e-5,
            "got_z={got_z} expected_z={expected_z}"
        );
    }
}
