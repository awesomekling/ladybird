// Frame states take int32 values unboxed where only exits read their boxings, so that the boxings go away. The builder
// boxes the sum for the loop phi it flows into, and once representation selection unboxes the phi, only the exit of
// the increment after it reads the boxing.

function sumElements(array, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        const next = sum + array[i];
        sum = next;
    }
    return sum;
}
jit.prepare(sumElements);
for (let i = 0; i < 10; ++i) sumElements([1, 2, 3, 4], 4);
jit.compile(sumElements);

// CHECK-FUNCTION: sumElements
// CHECK-PASS: loop invariant code motion
// CHECK: [[SUM:v[0-9]+]]:int32 = Int32Add
// CHECK-NEXT: [[BOXED:v[0-9]+]] = BoxInt32 ([[SUM]])
// CHECK: at {l0=[[BOXED]], l1={{v[0-9]+}}}
// CHECK-PASS: exit unboxing
// CHECK: loop:
// CHECK: [[TOTAL:v[0-9]+]]:int32 = Phi
// CHECK-NOT: BoxInt32 ([[TOTAL]])
// CHECK: BranchBool
// CHECK: [[RESULT:v[0-9]+]] = BoxInt32 ([[TOTAL]])
// CHECK-NEXT: Return ([[RESULT]])
// CHECK: at {l0=[[SUM]], l1={{v[0-9]+}}}
// CHECK-PASS: dead code elimination
// CHECK-NOT: = BoxInt32 ([[SUM]])
// CHECK: frame states:

// Neither accumulator needs boxing on a trip around the loop.
function totals(n) {
    let a = 0.25;
    let b = -0.5;
    for (let i = 0; i < n; ++i) {
        a += 0.125;
        b -= 0.25;
    }
    return { a, b };
}

// A return from inside the loop still needs the boxed accumulator.
function twoExits(n, stop) {
    let sum = 0.125;
    for (let i = 0; i < n; ++i) {
        if (i === stop) return sum;
        sum += 0.25;
    }
    return sum;
}

jit.prepare(totals);
jit.prepare(twoExits);
for (let i = 0; i < 10; ++i) {
    totals(i);
    twoExits(i, 3);
}
jit.compile(totals);
jit.compile(twoExits);

// CHECK-FUNCTION: totals
// CHECK-PASS: exit unboxing
// CHECK: loop:
// CHECK: :float64 = Phi
// CHECK-NOT: BoxFloat64
// CHECK: BranchBool
// CHECK: BoxFloat64
// CHECK-NEXT: BoxFloat64
// CHECK: InitializeNamed

// CHECK-FUNCTION: twoExits
// CHECK-PASS: exit unboxing
// CHECK: loop:
// CHECK: [[VALUE:v[0-9]+]] = BoxFloat64
// CHECK: BranchBool
// CHECK: Return ([[VALUE]])
// CHECK: Return ([[VALUE]])

const result = totals(20);
if (result.a !== 2.75 || result.b !== -5.5 || twoExits(20, 5) !== 1.375 || twoExits(20, -1) !== 5.125) {
    throw new Error("Wrong loop result");
}
