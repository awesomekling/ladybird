// Elements of Uint8Array and Uint16Array are never negative and have few values: tests of their sign are constants,
// and so are the bounds checks of tables that have an entry for each value. As doubles, they compare like int32 values.

const bytes = new Uint8Array(16).fill(200);
const table = new Int32Array(256).fill(7);
function isNegative(i) {
    return bytes[i & 15] < 0 ? 1 : 2;
}
function lookUp(i) {
    return table[bytes[i & 15]];
}
for (let f of [isNegative, lookUp]) {
    jit.prepare(f);
    for (let i = 0; i < 40; ++i) f(i);
    jit.compile(f);
}
if (isNegative(3) !== 2 || lookUp(3) !== 7) throw new Error("wrong result");

// CHECK-FUNCTION: isNegative
// CHECK-PASS: dead code elimination
// CHECK-NOT: Int32LessThan
// CHECK: Return
// CHECK-NOT: Int32LessThan
// CHECK: frame states:

// CHECK-FUNCTION: lookUp
// CHECK-PASS: loop invariant code motion
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:256)
// CHECK-PASS: bounds check elimination
// CHECK-NOT: CheckBounds ({{v[0-9]+}}, #i32:256)
// CHECK: LoadElementAt TypedArray(Int32)

// Branches with no other use of the element can compare it in memory.
function highBit(a, i) {
    return a[i] >= 128 ? i : -1;
}
function sentinel(a, i) {
    if (a[i] === 65535) return -1;
    return i;
}
function negative(a, i) {
    return a[i] < -1 ? i : -1;
}
function alsoUsed(a, i) {
    const value = a[i];
    return value === 0 ? -1 : value;
}
const octets = new Uint8Array([0, 127, 128, 255]);
const words = new Uint16Array([0, 255, 65534, 65535]);
const signed = new Int32Array([-2147483648, -2, -1, 2147483647]);
for (const [f, a] of [
    [highBit, octets],
    [sentinel, words],
    [negative, signed],
    [alsoUsed, octets],
]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) f(a, i & 3);
    jit.compile(f);
}

// CHECK-FUNCTION: highBit
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadElementAt
// CHECK: BranchTypedArrayUint8

// CHECK-FUNCTION: sentinel
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadElementAt
// CHECK: BranchTypedArrayUint16

// CHECK-FUNCTION: negative
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadElementAt
// CHECK: BranchTypedArrayInt32

// CHECK-FUNCTION: alsoUsed
// CHECK-PASS: frame initialization
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK-NOT: BranchTypedArrayUint8

if (highBit(octets, 1) !== -1 || highBit(octets, 2) !== 2 || highBit(octets, 3) !== 3)
    throw new Error("byte comparison");
if (sentinel(words, 1) !== 1 || sentinel(words, 3) !== -1 || sentinel(words, 4) !== 4)
    throw new Error("word comparison");
if (negative(signed, 0) !== 0 || negative(signed, 2) !== -1 || negative(signed, 3) !== -1)
    throw new Error("int32 comparison");
if (alsoUsed(octets, 0) !== -1 || alsoUsed(octets, 3) !== 255) throw new Error("missing value");
