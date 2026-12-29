// OPTIONS: stress-osr
// The compiled path carries an int32 across the loop. Check the interpreter's
// value on entry so the load and store can use the same representation.
function copyLater(source, dest, n) {
    const value = source[0];
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += i;
    dest[0] = value;
    return sum;
}

// A value from another compiled path can still be a double.
function mixedLoop(source, dest, n, other, flag) {
    let value = source[0];
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        if (flag && i === 1) value = other;
        sum += i;
    }
    dest[0] = value;
    return sum;
}

const from = new Int32Array([-42]);
const to = new Int32Array(1);
for (const f of [copyLater, mixedLoop]) {
    jit.prepare(f);
    for (let i = 0; i < 32; ++i) f(from, to, i, 3.5, i & 1);
    jit.compile(f);
}

// CHECK-FUNCTION: copyLater
// CHECK-PASS: representation selection
// CHECK: [[SLOT:v[0-9]+]] = LoadSlot l0
// CHECK: [[OSR:v[0-9]+]]:int32 = CheckInt32 ([[SLOT]])
// CHECK: [[VALUE:v[0-9]+]]:int32 = LoadElementAt TypedArray(Int32)
// CHECK: :int32 = Phi ([[OSR]], [[VALUE]],
// CHECK-PASS: dead code elimination
// CHECK-NOT: Int32ToFloat64
// CHECK-NOT: Float64ToInt32
// CHECK: StoreElementAt TypedArray(Int32)

// CHECK-FUNCTION: mixedLoop
// CHECK-PASS: representation selection
// CHECK: [[SLOT:v[0-9]+]] = LoadSlot l0
// CHECK: [[OSR:v[0-9]+]]:float64 = CheckNumber ([[SLOT]])
// CHECK: [[VALUE:v[0-9]+]]:int32 = LoadElementAt TypedArray(Int32)
// CHECK: [[DOUBLE:v[0-9]+]]:float64 = Int32ToFloat64 ([[VALUE]])
// CHECK: :float64 = Phi ([[OSR]], [[DOUBLE]],

if (copyLater(from, to, 23) !== 253 || to[0] !== -42) throw new Error("Wrong int32");
if (mixedLoop(from, to, 32, 1.5, true) !== 496 || to[0] !== 1) throw new Error("Wrong double");
