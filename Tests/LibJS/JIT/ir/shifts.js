// The effective count is always in [0, 31]. Shifting by a nonzero count clears the sign bit, while shifting
// a negative number by 32 can still give a result outside the int32 range.

function highByte(x) {
    return x >>> 56;
}
function unsigned(x) {
    return x >>> 32;
}
function masked(x, n) {
    x |= 0;
    return (x << (n & 31)) ^ (x >> (n & 15));
}
for (const f of [highByte, unsigned, masked]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, i);
    jit.compile(f);
}

// CHECK-FUNCTION: highByte
// CHECK-PASS: graph building
// CHECK: Int32WrappingUnsignedRightShift

// CHECK-FUNCTION: unsigned
// CHECK-PASS: frame initialization
// CHECK: Int32UnsignedRightShift

// CHECK-FUNCTION: masked
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32BitwiseAnd
// CHECK: Int32LeftShift
// CHECK: Int32BitwiseAnd ({{v[0-9]+}}, #i32:15)
// CHECK: Int32RightShift

if (highByte(-1) !== 255 || unsigned(-1) !== 4294967295 || masked(2, 48) !== 131074) {
    throw new Error("Wrong shift result");
}

// With double inputs the unsigned result starts out converted to a double.
// A nonzero count lets us keep the bits through boxing and further arithmetic.
function shiftedDouble(x) {
    return x >>> 5;
}
function shiftedPair(x) {
    return (x >>> 7) ^ (x >>> 18);
}
function unsignedDouble(x) {
    return x >>> 32;
}
for (const f of [shiftedDouble, shiftedPair, unsignedDouble]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i + 0.25);
    jit.compile(f);
}

// CHECK-FUNCTION: shiftedDouble
// CHECK-PASS: frame initialization
// CHECK: Int32WrappingUnsignedRightShift
// CHECK-NOT: Uint32ToFloat64
// CHECK: BoxInt32

// CHECK-FUNCTION: shiftedPair
// CHECK-PASS: frame initialization
// CHECK: Int32WrappingUnsignedRightShift
// CHECK-NOT: Uint32ToFloat64
// CHECK-NOT: CheckUint32IsInt32
// CHECK: Int32BitwiseXor

// CHECK-FUNCTION: unsignedDouble
// CHECK-PASS: frame initialization
// CHECK: Uint32ToFloat64
// CHECK: BoxFloat64

if (shiftedDouble(-1.5) !== 134217727 || shiftedPair(-1.5) !== 33538048 || unsignedDouble(-1.5) !== 4294967295) {
    throw new Error("Wrong shift of a double");
}

// Matching shifts extend the sign of a byte or word, including counts reduced modulo 32.
function signByte(x) {
    return (x << 56) >> 24;
}
function signWord(x) {
    return (x << 16) >> -16;
}
function differentCounts(x) {
    return (x << 24) >> 16;
}
function keepShift(x) {
    const shifted = x << 24;
    return (shifted >> 24) ^ shifted;
}
for (const f of [signByte, signWord, differentCounts, keepShift]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}

// CHECK-FUNCTION: signByte
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32LeftShift
// CHECK: Int32SignExtend8
// CHECK-NOT: Int32RightShift

// CHECK-FUNCTION: signWord
// CHECK-PASS: frame initialization
// CHECK: Int32SignExtend16

// CHECK-FUNCTION: differentCounts
// CHECK-PASS: frame initialization
// CHECK: Int32LeftShift
// CHECK: Int32RightShift

// CHECK-FUNCTION: keepShift
// CHECK-PASS: frame initialization
// CHECK: Int32LeftShift
// CHECK: Int32RightShift

if (
    signByte(0x180) !== -128 ||
    signWord(0x1ffff) !== -1 ||
    differentCounts(255) !== -256 ||
    keepShift(255) !== 0xffffff
) {
    throw new Error("Wrong sign extension");
}
