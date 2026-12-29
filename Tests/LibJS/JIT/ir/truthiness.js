// The truthiness of an int32 value compares it with 0, without boxing it.

function elementOr(data, i) {
    return data[i] || 65536;
}
const data = new Uint16Array([0, 1, 2]);
jit.prepare(elementOr);
for (let i = 0; i < 10; ++i) elementOr(data, i % 3);
jit.compile(elementOr);
if (elementOr(data, 0) !== 65536 || elementOr(data, 2) !== 2) throw new Error("wrong truthiness");

// CHECK-FUNCTION: elementOr
// CHECK-PASS: frame initialization
// CHECK: [[ELEMENT:v\d+]]:int32 = LoadElementAt TypedArray(Uint16)
// CHECK-NOT: BranchTruthy
// CHECK: BranchInt32StrictlyInequals ([[ELEMENT]], #i32:0)

// Both integer and floating point values live across the truthiness
// helper for BigInts. Exercise both ways out of it and the symbol fast path.
function weigh(values, step) {
    let mask = 0;
    let sum = 0.25;
    for (let i = 0; i < values.length; ++i) {
        mask <<= 1;
        if (values[i]) {
            mask |= 1;
            sum += step;
        } else {
            sum -= step;
        }
    }
    return mask + sum;
}
const mixed = [0n, 1n, Symbol(), -5n, 0n];
jit.prepare(weigh);
for (let i = 0; i < 10; ++i) weigh(mixed, 1.25);
jit.compile(weigh);
if (weigh(mixed, 1.25) !== 15.5 || weigh([Symbol(), 0n], 2.5) !== 2.25) throw new Error("wrong sum");

// CHECK-FUNCTION: weigh
// CHECK-PASS: frame initialization
// CHECK: BranchTruthy

// A double is truthy if it is ordered and not equal to zero.
function testDouble(values, i) {
    return values[i] ? 1 : 0;
}
const doubles = new Float64Array([0, -0, NaN, Number.MIN_VALUE, -2.5, Infinity, -Infinity]);
jit.prepare(testDouble);
for (let i = 0; i < 20; ++i) testDouble(doubles, i % doubles.length);
jit.compile(testDouble);
for (let i = 0; i < doubles.length; ++i) {
    if (testDouble(doubles, i) !== (i < 3 ? 0 : 1)) throw new Error("wrong double truthiness");
}

// CHECK-FUNCTION: testDouble
// CHECK-PASS: frame initialization
// CHECK: [[DOUBLE:v\d+]]:float64 = LoadElementAt TypedArray(Float64)
// CHECK-NOT: BoxFloat64
// CHECK: BranchFloat64Truthy ([[DOUBLE]])

// The first branch decides the last one on the same value.
function repeated(x, y) {
    if (!x) return 7;
    if (y) return x ? 13 : 17;
    return 42;
}
jit.prepare(repeated);
for (let i = 0; i < 20; ++i) repeated(mixed[i % mixed.length], i & 1);
jit.compile(repeated);
if (repeated(0n, 1) !== 7 || repeated(Symbol(), 1) !== 13 || repeated("x", 0) !== 42) throw new Error("wrong branch");

// CHECK-FUNCTION: repeated
// CHECK-PASS: check elimination
// CHECK: BranchTruthy ([[X:v\d+]])
// CHECK: BranchTruthy
// CHECK-NOT: BranchTruthy ([[X]])

// When the left operand is truthy, the test after the join is redundant.
function threadOr(a) {
    let count = 0;
    for (let i = 0; i < a.length; ++i) {
        const x = a[i] || a[2];
        if (x) ++count;
    }
    return count;
}
const entries = [null, true, Symbol(), 0n, -1n, "", "a", {}];
jit.prepare(threadOr);
for (let i = 0; i < 10; ++i) threadOr(entries);
jit.compile(threadOr);
if (threadOr(entries) !== 8 || threadOr([false, {}, null, 2n]) !== 2) throw new Error("wrong count");

// CHECK-FUNCTION: threadOr
// CHECK-PASS: branch fusion
// CHECK: [[FALLBACK:v\d+]] = LoadElementAt Packed
// CHECK: [[VALUE:v\d+]] = LoadElementAt Packed
// CHECK: BranchTruthy ([[VALUE]])
// CHECK-NOT: Phi
// CHECK: BranchTruthy ([[FALLBACK]])
