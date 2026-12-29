// The first access makes the storage available before the address arithmetic.
// A byte offset in a 16 by 16 matrix is a multiple of the element size.
const matrix = new Float32Array(256);
function readAligned(i, j) {
    return matrix[0] + matrix[(((i & 15) << 6) + ((j & 15) << 2)) >> 2];
}

function writeAligned(i, j) {
    matrix[0] = 1;
    matrix[(((i & 15) << 6) + ((j & 15) << 2)) >> 2] = 3.5;
}

function readUnaligned(i, j) {
    return matrix[0] + matrix[(((i & 15) << 6) + (j & 63)) >> 2];
}

function readDifferentScale(i, j) {
    return matrix[0] + matrix[(((i & 15) << 6) + ((j & 15) << 2)) >> 3];
}

function readSigned(i) {
    return matrix[0] + matrix[(i & -4) >> 2];
}

for (const f of [readAligned, writeAligned, readUnaligned, readDifferentScale, readSigned]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) f(i, i + 1);
    jit.compile(f);
}
matrix.fill(0);
writeAligned(15, 15);
if (readAligned(15, 15) !== 4.5 || readUnaligned(15, 63) !== 4.5 || readDifferentScale(15, 15) !== 1)
    throw new Error("wrong element");
if (!Number.isNaN(readSigned(-4))) throw new Error("missing bounds check");

// CHECK-FUNCTION: readAligned
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32RightShift
// CHECK: LoadElementAtOffset TypedArray(Float32) Bytes

// CHECK-FUNCTION: writeAligned
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32RightShift
// CHECK: StoreElementAtOffset TypedArray(Float32) Bytes

// CHECK-FUNCTION: readUnaligned
// CHECK-PASS: frame initialization
// CHECK: Int32RightShift
// CHECK: LoadElementAt TypedArray(Float32)

// CHECK-FUNCTION: readDifferentScale
// CHECK-PASS: frame initialization
// CHECK: Int32RightShift
// CHECK: LoadElementAt TypedArray(Float32)

// CHECK-FUNCTION: readSigned
// CHECK-PASS: frame initialization
// CHECK: Int32RightShift
// CHECK: CheckBounds
// CHECK: LoadElementAt TypedArray(Float32)
