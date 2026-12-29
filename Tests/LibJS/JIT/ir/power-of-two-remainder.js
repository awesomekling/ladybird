// The sign of the divisor does not affect a remainder, including a zero one.
function mod4(x) {
    return x % 4;
}

function modMinusOne(x) {
    return x % -1;
}

function mod3(x) {
    return x % 3;
}

for (const f of [mod4, modMinusOne, mod3]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i + 0.125);
    jit.compile(f);
}

// CHECK-FUNCTION: mod4
// CHECK-PASS: frame initialization
// CHECK: [[X:v[0-9]+]]:float64 = CheckNumber
// CHECK: [[R:v[0-9]+]]:float64 = Float64ModPowerOfTwo 4 ([[X]])
// CHECK-NEXT: BoxFloat64 ([[R]])

// CHECK-FUNCTION: modMinusOne
// CHECK-PASS: frame initialization
// CHECK: Float64ModPowerOfTwo 1

// CHECK-FUNCTION: mod3
// CHECK-PASS: frame initialization
// CHECK-NOT: Float64ModPowerOfTwo
// CHECK: CallSlowPath ModRhsInt32

for (const x of [-0, -8, -Number.MAX_VALUE]) {
    if (!Object.is(mod4(x), -0) || !Object.is(modMinusOne(x), -0)) throw new Error("Lost negative zero");
}
for (const x of [NaN, Infinity, -Infinity]) {
    if (!Number.isNaN(mod4(x)) || !Number.isNaN(modMinusOne(x))) throw new Error("Expected NaN");
}
if (mod4(11.5) !== 3.5 || modMinusOne(-7.25) !== -0.25 || mod4(Number.MIN_VALUE) !== Number.MIN_VALUE)
    throw new Error("Wrong fraction");
if (mod4(2 ** 52 + 3) !== 3 || mod4("-5.25") !== -1.25) throw new Error("Wrong remainder");

// With int32 feedback, correct a negative remainder and exit for -0.
function modMinusEight(x) {
    return x % -8;
}

jit.prepare(modMinusEight);
for (let i = 0; i < 10; ++i) modMinusEight(i);
jit.compile(modMinusEight);

// CHECK-FUNCTION: modMinusEight
// CHECK-PASS: frame initialization
// CHECK: Int32Mod ({{v[0-9]+}}, #i32:-8)

if (modMinusEight(15) !== 7 || modMinusEight(-15) !== -7 || !Object.is(modMinusEight(-16), -0))
    throw new Error("Wrong int32 remainder");
