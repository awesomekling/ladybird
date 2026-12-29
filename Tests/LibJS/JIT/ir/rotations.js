// The counts are taken modulo 32. Complementary shifts have no bits in common.
function rotateLeft(x) {
    return (x << 8) | (x >>> 24);
}
function rotateRight(x) {
    return (x >>> 39) ^ (x << 25);
}
function overlapping(x) {
    return (x << 7) ^ (x >>> 23);
}
function signed(x) {
    return (x << 22) | (x >> 10);
}
function differentWords(x, y) {
    return (x << 22) | (y >>> 10);
}
function chain(x) {
    return (x >>> 7) ^ (x >>> 18) ^ (x >>> 3) ^ (x << 25) ^ (x << 14);
}
function shared(x) {
    const t = (x >>> 7) ^ (x >>> 18);
    return (t + (t ^ (x << 25))) | 0;
}
function mixed(x) {
    return ((x >>> 7) | (x >>> 18)) ^ (x << 25);
}
for (const f of [rotateLeft, rotateRight, overlapping, signed, differentWords, chain, shared, mixed]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, i + 1);
    jit.compile(f);
}

// CHECK-FUNCTION: rotateLeft
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32LeftShift
// CHECK: Int32RotateRight 24

// CHECK-FUNCTION: rotateRight
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32WrappingUnsignedRightShift
// CHECK: Int32RotateRight 7

// CHECK-FUNCTION: overlapping
// CHECK-PASS: frame initialization
// CHECK: Int32BitwiseXor

// CHECK-FUNCTION: signed
// CHECK-PASS: frame initialization
// CHECK: Int32BitwiseOr

// CHECK-FUNCTION: differentWords
// CHECK-PASS: frame initialization
// CHECK: Int32BitwiseOr

// CHECK-FUNCTION: chain
// CHECK-PASS: frame initialization
// CHECK: Int32RotateRight 7
// CHECK: Int32RotateRight 18
// CHECK: Int32WrappingUnsignedRightShift
// CHECK-NOT: Int32LeftShift
// CHECK: BoxInt32

// CHECK-FUNCTION: shared
// CHECK-PASS: frame initialization
// CHECK: Int32LeftShift

// CHECK-FUNCTION: mixed
// CHECK-PASS: frame initialization
// CHECK: Int32LeftShift

if (rotateLeft(-2147483647) !== 384 || rotateRight(128) !== 1 || rotateRight(127) !== -33554432) {
    throw new Error("Wrong rotation");
}
