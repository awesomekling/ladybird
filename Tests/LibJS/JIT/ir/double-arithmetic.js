function half(x) {
    return x / 2;
}
function negativeQuarter(x) {
    return x / -4;
}
function third(x) {
    return x / 3;
}
function tinyDivisor(x) {
    return x / 5e-324;
}
function identity(x) {
    return (x * 1) / 1 - 0;
}
function addZero(x) {
    return x + 0;
}
function scale(x) {
    return 0.5 * x;
}
for (const f of [half, negativeQuarter, third, tinyDivisor, identity, addZero, scale]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i + 0.5);
    jit.compile(f);
}

// CHECK-FUNCTION: half
// CHECK-PASS: frame initialization
// CHECK: Float64Mul ({{v[0-9]+}}, #0x3fe0000000000000)

// CHECK-FUNCTION: negativeQuarter
// CHECK-PASS: frame initialization
// CHECK: Float64Mul ({{v[0-9]+}}, #0xbfd0000000000000)

// CHECK-FUNCTION: third
// CHECK-PASS: frame initialization
// CHECK: Float64Div

// CHECK-FUNCTION: tinyDivisor
// CHECK-PASS: frame initialization
// CHECK: Float64Div

// CHECK-FUNCTION: identity
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Float64Mul
// CHECK-COUNT-0: Float64Div
// CHECK-COUNT-0: Float64Sub

// CHECK-FUNCTION: addZero
// CHECK-PASS: frame initialization
// CHECK: Float64Add

// CHECK-FUNCTION: scale
// CHECK-PASS: frame initialization
// CHECK: Float64Mul ({{v[0-9]+}}, #0x3fe0000000000000)

for (const x of [0, -0, Infinity, -Infinity, NaN, 1.5, Number.MIN_VALUE, 3 * Number.MIN_VALUE, Number.MAX_VALUE]) {
    if (!Object.is(half(x), x / 2) || !Object.is(negativeQuarter(x), x / -4)) throw new Error("division");
    if (!Object.is(identity(x), x) || !Object.is(addZero(x), x + 0)) throw new Error("identity");
    if (!Object.is(scale(x), x * 0.5)) throw new Error("scale");
}
if (tinyDivisor(Number.MIN_VALUE) !== 1) throw new Error("overflowing reciprocal");

function exactEighth(x) {
    return x / 8;
}
function fractionalEighth(x) {
    return x / 8;
}
jit.prepare(exactEighth);
jit.prepare(fractionalEighth);
for (let i = 0; i < 10; ++i) {
    exactEighth(i * 8);
    fractionalEighth(i);
}
jit.compile(exactEighth);
jit.compile(fractionalEighth);

// CHECK-FUNCTION: exactEighth
// CHECK-PASS: frame initialization
// CHECK: Int32DivPowerOfTwo 3
// CHECK-NOT: Float64Mul

// CHECK-FUNCTION: fractionalEighth
// CHECK-PASS: frame initialization
// CHECK: Float64Mul

for (const x of [0, -8, -0x80000000, 0x7ffffff8, -3, 5, -0]) {
    if (!Object.is(exactEighth(x), x / 8) || !Object.is(fractionalEighth(x), x / 8)) throw new Error("eighth");
}
