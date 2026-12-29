// The loop test keeps i below the length. The storage still has to
// cover that length, including after entering the loop with new inputs.
function sum(a) {
    let result = 0;
    for (let i = 0; i < a.length; ++i) result = (result + a[i]) | 0;
    return result;
}

const holey = [1, 2, 3, 4];
delete holey[1];
holey[1] = 2;
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(holey);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: refinement removal
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity
// CHECK: CheckLoopLimit ([[LENGTH]], [[CAPACITY]])
// CHECK: loop:
// CHECK: BranchInt32LessThan ([[I:v[0-9]+]], [[LENGTH]])
// CHECK: LoadElementAt Holey ({{v[0-9]+}}, [[I]],
// CHECK: CheckNotHole
// CHECK-COUNT-0: CheckBounds

if (sum(holey) !== 10) throw new Error("stored elements");
holey.length = 400;
if (sum(holey) !== 0 || sum([]) !== 0) throw new Error("missing elements");

function sumFrom(a, start) {
    let result = 0;
    for (let i = start; i < a.length; ++i) result = (result + a[i]) | 0;
    return result;
}

const values = [1, 2, 3, 4];
jit.prepare(sumFrom);
for (let i = 0; i < 10; ++i) sumFrom(values, 0);
jit.compile(sumFrom);

// CHECK-FUNCTION: sumFrom
// CHECK-PASS: refinement removal
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

values[-1] = 7;
if (sumFrom(values, -1) !== 17) throw new Error("negative start");

// For typed arrays, the limit is the exact bound on the access.
function sumTyped(a) {
    let result = 0;
    for (let i = 0; i < a.length; i = (i + 1) | 0) result = (result + a[i]) | 0;
    return result;
}

const view = new Int32Array(values);
jit.prepare(sumTyped);
for (let i = 0; i < 10; ++i) sumTyped(view);
jit.compile(sumTyped);

// CHECK-FUNCTION: sumTyped
// CHECK-PASS: refinement removal
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadTypedArrayLength
// CHECK: CheckTypedArrayLength ([[LENGTH]])
// CHECK: loop:
// CHECK: BranchInt32LessThan ([[I:v[0-9]+]], [[LENGTH]])
// CHECK: LoadElementAt TypedArray(Int32) ({{v[0-9]+}}, [[I]],
// CHECK-COUNT-0: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

if (sumTyped(view) !== 10 || sumTyped(new Int32Array(0)) !== 0) throw new Error("typed array bounds");
