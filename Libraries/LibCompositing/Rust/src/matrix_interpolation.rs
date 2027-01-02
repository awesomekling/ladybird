/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Interpolation of transformation matrices by decomposing them, which the main thread does to compute the style of a
//! transform animation and the compositor to sample one.

use ak::math;
use libgfx_rust::matrix::DoubleMatrix4x4;
use libgfx_rust::trigonometry;

fn interpolate_f64(from: f64, to: f64, delta: f64) -> f64 {
    // NB: The difference of two infinite values isn't a number.
    if from == to { from } else { from + (to - from) * delta }
}

/// A matrix by row and then column.
pub type Matrix4 = [[f64; 4]; 4];

pub struct DecomposedMatrix {
    pub translation: [f64; 3],
    pub scale: [f64; 3],
    pub skew: [f64; 3],
    pub rotation: [f64; 4],
    pub perspective: [f64; 4],
}

pub fn identity_matrix() -> Matrix4 {
    std::array::from_fn(|row| std::array::from_fn(|column| if row == column { 1.0 } else { 0.0 }))
}

pub fn multiply_matrices(left: Matrix4, right: Matrix4) -> Matrix4 {
    DoubleMatrix4x4 { elements: left }
        .multiplied(DoubleMatrix4x4 { elements: right })
        .elements
}

// Reduce the matrix with partial pivoting. For an unaugmented matrix the
// pivots alone establish invertibility. Eliminate above them only when we
// need the inverse, and skip columns already reduced.
fn reduce_matrix<const N: usize>(matrix: &mut [[f64; N]; 4]) -> Option<()> {
    #[inline(always)]
    fn eliminate<const N: usize>(matrix: &mut [[f64; N]; 4], column: usize) -> Option<()> {
        // Absolute values have the same ordering as their unsigned bits, including NaNs.
        let pivot_row = (column..4).max_by_key(|&row| matrix[row][column].abs().to_bits())?;
        let pivot = matrix[pivot_row][column];
        if pivot == 0.0 {
            return None;
        }
        matrix.swap(column, pivot_row);
        for value in &mut matrix[column][column + 1..] {
            *value /= pivot;
        }
        let pivot_values = matrix[column];
        for (row, values) in matrix.iter_mut().enumerate() {
            if row == column || (N == 4 && row < column) {
                continue;
            }
            let factor = values[column];
            for index in column + 1..N {
                values[index] -= factor * pivot_values[index];
            }
        }
        Some(())
    }
    // Keep the pivot column constant so each step can operate on just the remaining lanes.
    eliminate(matrix, 0)?;
    eliminate(matrix, 1)?;
    eliminate(matrix, 2)?;
    eliminate(matrix, 3)
}

fn affine_part(matrix: &Matrix4) -> Matrix4 {
    [matrix[0], matrix[1], matrix[2], [0.0, 0.0, 0.0, 1.0]]
}

fn check_affine_matrix_invertible(matrix: &Matrix4) -> Option<()> {
    // With an independent, nonzero Z scale, only the XY block can be singular. Match the pivot
    // order and division in reduce_matrix. A determinant can round to zero for different inputs.
    let [a, b, c, _] = matrix;
    if a[2] == 0.0 && b[2] == 0.0 && c[0] == 0.0 && c[1] == 0.0 && c[2] != 0.0 {
        let (top, bottom) = if a[0].abs().to_bits() > b[0].abs().to_bits() {
            (a, b)
        } else {
            (b, a)
        };
        if top[0] == 0.0 || bottom[1] - bottom[0] * (top[1] / top[0]) == 0.0 {
            return None;
        }
        return Some(());
    }
    reduce_matrix(&mut affine_part(matrix))
}

fn invert_matrix(matrix: Matrix4) -> Option<Matrix4> {
    let mut augmented = [[0.0; 8]; 4];
    for row in 0..4 {
        augmented[row][..4].copy_from_slice(&matrix[row]);
        augmented[row][row + 4] = 1.0;
    }
    reduce_matrix(&mut augmented)?;
    Some(std::array::from_fn(|row| {
        std::array::from_fn(|column| augmented[row][column + 4])
    }))
}

pub fn vector_length(vector: [f64; 3]) -> f64 {
    vector.iter().map(|component| component * component).sum::<f64>().sqrt()
}

fn vector_dot(left: [f64; 3], right: [f64; 3]) -> f64 {
    left.iter().zip(right).map(|(left, right)| left * right).sum()
}

fn vector_cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

/// https://drafts.csswg.org/css-transforms-1/#supporting-functions
pub fn combine_vectors(left: [f64; 3], right: [f64; 3], left_scale: f64, right_scale: f64) -> [f64; 3] {
    std::array::from_fn(|index| left_scale * left[index] + right_scale * right[index])
}

/// https://drafts.csswg.org/css-transforms-2/#decomposing-a-3d-matrix
pub fn decompose_matrix(mut matrix: Matrix4) -> Option<DecomposedMatrix> {
    // Normalize the matrix.
    if matrix[3][3] == 0.0 {
        return None;
    }
    let normalization = matrix[3][3];
    if normalization != 1.0 {
        for row in &mut matrix {
            for value in row {
                *value /= normalization;
            }
        }
    }

    // perspectiveMatrix is used to solve for perspective, but it also provides
    // an easy way to test for singularity of the upper 3x3 component.
    // First, isolate perspective.
    let perspective = if matrix[3][0] != 0.0 || matrix[3][1] != 0.0 || matrix[3][2] != 0.0 {
        // rightHandSide is the right hand side of the equation.
        // Note: It is the bottom side in a row-major matrix
        let bottom_side = matrix[3];
        // Solve the equation by inverting perspectiveMatrix and multiplying
        // rightHandSide by the inverse.
        let inverse_perspective_matrix = invert_matrix(affine_part(&matrix))?;
        std::array::from_fn(|row| {
            (0..4)
                .map(|column| inverse_perspective_matrix[column][row] * bottom_side[column])
                .sum()
        })
    } else {
        // No perspective.
        // OPTIMIZATION: Only the singularity check needs perspectiveMatrix in this case.
        check_affine_matrix_invertible(&matrix)?;
        [0.0, 0.0, 0.0, 1.0]
    };

    // Next take care of translation
    let translation = [matrix[0][3], matrix[1][3], matrix[2][3]];

    // Now get scale and shear. 'row' is a 3 element array of 3 component vectors
    let mut row: [[f64; 3]; 3] =
        std::array::from_fn(|column| [matrix[0][column], matrix[1][column], matrix[2][column]]);

    // Compute X scale factor and normalize first row.
    let mut scale = [0.0; 3];
    scale[0] = vector_length(row[0]);
    row[0] = row[0].map(|value| value / scale[0]);

    // Compute XY shear factor and make 2nd row orthogonal to 1st.
    let mut skew = [0.0; 3];
    skew[0] = vector_dot(row[0], row[1]);
    row[1] = combine_vectors(row[1], row[0], 1.0, -skew[0]);

    // Now, compute Y scale and normalize 2nd row.
    scale[1] = vector_length(row[1]);
    row[1] = row[1].map(|value| value / scale[1]);
    skew[0] /= scale[1];

    // OPTIMIZATION: The unit Z axis is already orthogonal to a 2D transform. Require positive
    //               zeros for the two shears to stay positive, and let the full arithmetic
    //               propagate non-finite results from the first two normalizations.
    let positive_zeros = |values: [f64; 4]| values.iter().all(|value| value.to_bits() == 0);
    if row[2][2] == 1.0
        && positive_zeros([row[0][2], row[1][2], row[2][0], row[2][1]])
        && (row[0][0] + row[0][1] + row[1][0] + row[1][1]).is_finite()
    {
        scale[2] = 1.0;
    } else {
        // Compute XZ and YZ shears, orthogonalize 3rd row
        skew[1] = vector_dot(row[0], row[2]);
        row[2] = combine_vectors(row[2], row[0], 1.0, -skew[1]);
        skew[2] = vector_dot(row[1], row[2]);
        row[2] = combine_vectors(row[2], row[1], 1.0, -skew[2]);

        // Next, get Z scale and normalize 3rd row.
        scale[2] = vector_length(row[2]);
        row[2] = row[2].map(|value| value / scale[2]);
        skew[1] /= scale[2];
        skew[2] /= scale[2];
    }

    // At this point, the matrix (in rows) is orthonormal.
    // Check for a coordinate system flip.  If the determinant
    // is -1, then negate the matrix and the scaling factors.
    let pdum3 = vector_cross(row[1], row[2]);
    if vector_dot(row[0], pdum3) < 0.0 {
        for index in 0..3 {
            scale[index] *= -1.0;
            row[index] = row[index].map(|value| -value);
        }
    }

    // Now, get the rotations out
    let mut rotation = [
        0.5 * (1.0 + row[0][0] - row[1][1] - row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 - row[0][0] + row[1][1] - row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 - row[0][0] - row[1][1] + row[2][2]).max(0.0).sqrt(),
        0.5 * (1.0 + row[0][0] + row[1][1] + row[2][2]).max(0.0).sqrt(),
    ];
    if row[2][1] > row[1][2] {
        rotation[0] = -rotation[0];
    }
    if row[0][2] > row[2][0] {
        rotation[1] = -rotation[1];
    }
    if row[1][0] > row[0][1] {
        rotation[2] = -rotation[2];
    }

    Some(DecomposedMatrix {
        translation,
        scale,
        skew,
        rotation,
        perspective,
    })
}

/// https://drafts.csswg.org/css-transforms-2/#recomposing-to-a-3d-matrix
#[inline(always)]
pub fn rotation_matrix_from_quaternion([x, y, z, w]: [f64; 4]) -> DoubleMatrix4x4 {
    // Construct a composite rotation matrix from the quaternion values
    // rotationMatrix is a identity 4x4 matrix initially
    // NB: Unlike the other matrices in the pseudo-code, rotationMatrix is indexed by row and then column. Read the
    //     other way, it would be the inverse of the rotation that decomposing a matrix extracts.
    let mut rotation_matrix = identity_matrix();
    rotation_matrix[0][0] = 1.0 - 2.0 * (y * y + z * z);
    rotation_matrix[0][1] = 2.0 * (x * y - z * w);
    rotation_matrix[0][2] = 2.0 * (x * z + y * w);
    rotation_matrix[1][0] = 2.0 * (x * y + z * w);
    rotation_matrix[1][1] = 1.0 - 2.0 * (x * x + z * z);
    rotation_matrix[1][2] = 2.0 * (y * z - x * w);
    rotation_matrix[2][0] = 2.0 * (x * z - y * w);
    rotation_matrix[2][1] = 2.0 * (y * z + x * w);
    rotation_matrix[2][2] = 1.0 - 2.0 * (x * x + y * y);
    DoubleMatrix4x4 {
        elements: rotation_matrix,
    }
}

/// https://drafts.csswg.org/css-transforms-2/#recomposing-to-a-3d-matrix
pub fn recompose_matrix(values: DecomposedMatrix) -> Matrix4 {
    let mut matrix = identity_matrix();

    // apply perspective
    matrix[3] = values.perspective;

    // apply translation
    for row in &mut matrix {
        for column in 0..3 {
            row[3] += values.translation[column] * row[column];
        }
    }

    // apply rotation
    let matrix = DoubleMatrix4x4 { elements: matrix }.multiplied(rotation_matrix_from_quaternion(values.rotation));

    // apply skew
    // INTEROP: Like Blink, WebKit and Gecko, apply each skew independently. Clearing YZ only in the XZ
    //          branch as in the spec would apply YZ again with XY when XZ is zero.
    let mut matrix = matrix.skewed_3d(values.skew).elements;

    // apply scale
    for index in 0..3 {
        for row in &mut matrix {
            row[index] *= values.scale[index];
        }
    }
    matrix
}

/// https://drafts.csswg.org/css-transforms-2/#interpolation-of-decomposed-3d-matrix-values
fn slerp_quaternions(from: [f64; 4], to: [f64; 4], delta: f64) -> [f64; 4] {
    let product = from
        .iter()
        .zip(to)
        .map(|(from, to)| from * to)
        .sum::<f64>()
        .clamp(-1.0, 1.0);
    if product.abs() >= 1.0 {
        return from;
    }
    let theta = math::acos(product);
    let (sine, cosine) = trigonometry::sincos_f64(delta * theta);
    let weight = sine / (1.0 - product * product).sqrt();
    let from_multiplier = cosine - product * weight;
    if weight.abs() < f64::from(f32::EPSILON) {
        return from.map(|component| component * from_multiplier);
    }
    if from_multiplier.abs() < f64::from(f32::EPSILON) {
        return to.map(|component| component * weight);
    }
    std::array::from_fn(|index| from[index] * from_multiplier + to[index] * weight)
}

/// The rotation between two others, whichever way around is shorter.
pub fn slerp_quaternions_along_shortest_path(from: [f64; 4], to: [f64; 4], delta: f64) -> [f64; 4] {
    // AD-HOC: The specification's slerp pseudocode interpolates the quaternions as given, but a quaternion and its
    //         negation represent the same rotation. A negative dot product means the interpolation would travel the
    //         long way around the sphere. Negate one input to take the shortest path, as other engines do.
    let product: f64 = from.iter().zip(to).map(|(from, to)| from * to).sum();
    let from = if product < 0.0 {
        from.map(|component| -component)
    } else {
        from
    };
    slerp_quaternions(from, to, delta)
}

/// Whether `matrix` has the values of the identity matrix everywhere but in the six that `matrix()` takes.
/// https://drafts.csswg.org/css-transforms-1/#2d-matrix
pub fn is_2d_matrix(matrix: &Matrix4) -> bool {
    let identity = identity_matrix();
    matrix[2] == identity[2] && matrix[3] == identity[3] && matrix[0][2] == 0.0 && matrix[1][2] == 0.0
}

/// The parts of a matrix that is the product of a translation, a rotation, a skew along the x-axis and a scale.
struct Decomposed2dMatrix {
    translation: [f64; 2],
    /// In degrees.
    angle: f64,
    skew: f64,
    scale: [f64; 2],
}

/// https://drafts.csswg.org/css-transforms-1/#decomposing-a-2d-matrix
// INTEROP: Take a skew out of the matrix before the scale of the y-axis, as WPT expects. The spec takes the scale
//          first, and interpolates the components of the matrix that remains.
fn decompose_2d_matrix(matrix: &Matrix4) -> Option<Decomposed2dMatrix> {
    let x_axis = [matrix[0][0], matrix[1][0]];
    let y_axis = [matrix[0][1], matrix[1][1]];
    let determinant = x_axis[0] * y_axis[1] - x_axis[1] * y_axis[0];
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }

    // If determinant is negative, one axis was flipped.
    // Flip axis with minimum unit vector dot product.
    let mut x_scale = math::hypot(x_axis[0], x_axis[1]);
    if determinant < 0.0 && x_axis[0] < y_axis[1] {
        x_scale = -x_scale;
    }
    let y_scale = determinant / x_scale;

    let [cosine, sine] = x_axis.map(|component| component / x_scale);
    Some(Decomposed2dMatrix {
        translation: [matrix[0][3], matrix[1][3]],
        angle: math::atan2(sine, cosine).to_degrees(),
        skew: (cosine * y_axis[0] + sine * y_axis[1]) / y_scale,
        scale: [x_scale, y_scale],
    })
}

/// Decomposes two 2D matrices into parts that interpolate numerically from one to the other.
fn decompose_2d_matrices_to_interpolate(from: &Matrix4, to: &Matrix4) -> Option<[Decomposed2dMatrix; 2]> {
    let mut from = decompose_2d_matrix(from)?;
    let mut to = decompose_2d_matrix(to)?;

    // https://drafts.csswg.org/css-transforms-1/#interpolation-of-decomposed-2d-matrix-values
    // If x-axis of one is flipped, and y-axis of the other, convert to an unflipped rotation.
    if (from.scale[0] < 0.0 && to.scale[1] < 0.0) || (from.scale[1] < 0.0 && to.scale[0] < 0.0) {
        from.scale = from.scale.map(|scale| -scale);
        from.angle += if from.angle < 0.0 { 180.0 } else { -180.0 };
    }

    // Don't rotate the long way around.
    if from.angle == 0.0 {
        from.angle = 360.0;
    }
    if to.angle == 0.0 {
        to.angle = 360.0;
    }
    if (from.angle - to.angle).abs() > 180.0 {
        if from.angle > to.angle {
            from.angle -= 360.0;
        } else {
            to.angle -= 360.0;
        }
    }
    Some([from, to])
}

/// What the parts that two 2D matrices interpolate through are at the two of them, beside the angle: the translations
/// and the scales along both axes, and the factor that skews along the x-axis.
pub struct Interpolated2dParts {
    pub translations: [[f64; 2]; 2],
    pub skews: [f64; 2],
    pub scales: [[f64; 2]; 2],
}

pub fn parts_2d_matrices_interpolate_through(from: &Matrix4, to: &Matrix4) -> Option<Interpolated2dParts> {
    let [from, to] = decompose_2d_matrices_to_interpolate(from, to)?;
    Some(Interpolated2dParts {
        translations: [from.translation, to.translation],
        skews: [from.skew, to.skew],
        scales: [from.scale, to.scale],
    })
}

/// https://drafts.csswg.org/css-transforms-1/#interpolation-of-2d-matrices
fn interpolate_2d_matrices(from: &Matrix4, to: &Matrix4, delta: f64) -> Option<Matrix4> {
    let [from, to] = decompose_2d_matrices_to_interpolate(from, to)?;

    let interpolate_pair = |from: [f64; 2], to: [f64; 2]| -> [f64; 2] {
        std::array::from_fn(|index| interpolate_f64(from[index], to[index], delta))
    };
    let translation = interpolate_pair(from.translation, to.translation);
    let scale = interpolate_pair(from.scale, to.scale);
    let skew = interpolate_f64(from.skew, to.skew, delta);
    // NB: Without a full turn, whose sine isn't quite zero.
    let angle = interpolate_f64(from.angle, to.angle, delta) % 360.0;
    let (sine, cosine) = trigonometry::sincos_f64(angle.to_radians());

    // https://drafts.csswg.org/css-transforms-1/#recomposing-to-a-2d-matrix
    let mut matrix = identity_matrix();
    matrix[0][0] = cosine * scale[0];
    matrix[1][0] = sine * scale[0];
    matrix[0][1] = (cosine * skew - sine) * scale[1];
    matrix[1][1] = (sine * skew + cosine) * scale[1];
    matrix[0][3] = translation[0];
    matrix[1][3] = translation[1];
    Some(matrix)
}

/// None where one of the matrices cannot be decomposed.
/// https://drafts.csswg.org/css-transforms-2/#interpolation-of-3d-matrices
pub fn interpolate_matrices(from: Matrix4, to: Matrix4, delta: f64) -> Option<Matrix4> {
    if is_2d_matrix(&from) && is_2d_matrix(&to) {
        return interpolate_2d_matrices(&from, &to, delta);
    }
    let from = decompose_matrix(from)?;
    let to = decompose_matrix(to)?;
    let interpolate_array =
        |from: [f64; 3], to: [f64; 3]| std::array::from_fn(|index| interpolate_f64(from[index], to[index], delta));
    let perspective =
        std::array::from_fn(|index| interpolate_f64(from.perspective[index], to.perspective[index], delta));
    Some(recompose_matrix(DecomposedMatrix {
        translation: interpolate_array(from.translation, to.translation),
        scale: interpolate_array(from.scale, to.scale),
        skew: interpolate_array(from.skew, to.skew),
        rotation: slerp_quaternions(from.rotation, to.rotation, delta),
        perspective,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affine_decomposition_uses_the_same_pivots_as_perspective() {
        for [a, b, c, d] in [
            [0.0, 1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0, 2.0],
            [2.0, 1.0, 4.0, 2.0],
            [5.0, 1.0, 3.0, 0.6],
            [1.0, 1.0, 1.0, 1.0 + f64::EPSILON],
        ] {
            let matrix = [
                [a, b, 0.0, 5.0],
                [c, d, 0.0, 0.0],
                [0.0, 0.0, 2.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ];
            assert_eq!(decompose_matrix(matrix).is_some(), invert_matrix(matrix).is_some());
        }
        let matrix = [
            [2.0, 0.0, 0.0, 4.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.125, 0.0, -0.5, 1.0],
        ];
        assert_eq!(recompose_matrix(decompose_matrix(matrix).unwrap()), matrix);
    }

    #[test]
    fn recompose_applies_each_skew_once_without_xz_skew() {
        let matrix = [
            [1.0, 2.0, 0.0, 0.0],
            [0.0, 1.0, 3.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        assert_eq!(recompose_matrix(decompose_matrix(matrix).unwrap()), matrix);
        assert_eq!(interpolate_matrices(matrix, matrix, 0.5), Some(matrix));
    }
}
