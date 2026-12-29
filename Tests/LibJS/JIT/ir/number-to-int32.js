// A number check that only feeds ToInt32 can take the bits of a tagged int32 directly.
function asInt32(value) {
    return value | 0;
}
function fraction(value) {
    return value - (value | 0);
}
const numbers = [1.5, 1, NaN, -0, Infinity, -1.5, -2147483648, 2 ** 63 + 4096];
const expected = [1, 1, 0, 0, 0, -1, -2147483648, 4096];
for (const f of [asInt32, fraction]) {
    jit.prepare(f);
    for (let i = 0; i < 32; ++i) f(numbers[i & 7]);
    jit.compile(f);
}

// CHECK-FUNCTION: asInt32
// CHECK-PASS: refinement removal
// CHECK: [[NUMBER:v[0-9]+]]:float64 = CheckNumber ([[ARG:v[0-9]+]]) [[[STATE:fs[0-9]+]]]
// CHECK-NEXT: {{v[0-9]+}}:int32 = Float64ToInt32 ([[NUMBER]])
// CHECK-PASS: frame initialization
// CHECK: {{v[0-9]+}}:int32 = CheckNumberToInt32 ([[ARG]]) [[[STATE]]]

// CHECK-FUNCTION: fraction
// CHECK-PASS: frame initialization
// CHECK: [[DOUBLE:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: {{v[0-9]+}}:int32 = Float64ToInt32 ([[DOUBLE]])
// CHECK: Float64Sub ([[DOUBLE]],

for (let i = 0; i < numbers.length; ++i) {
    if (!Object.is(asInt32(numbers[i]), expected[i])) throw new Error("wrong conversion");
}
if (fraction(-3.5) !== -0.5) throw new Error("lost the original number");
let conversions = 0;
const object = {
    valueOf() {
        ++conversions;
        return -3.5;
    },
};
if (asInt32(object) !== -3 || conversions !== 1) throw new Error("wrong exit");
