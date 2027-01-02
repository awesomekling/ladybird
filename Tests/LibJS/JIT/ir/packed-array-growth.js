// Both the inline append and the call that grows the array preserve packed
// elements. The next store still has to check the new length and capacity.
function putPair(a, offset, x) {
    a[offset] = x;
    a[offset + 1] = x + 1;
    return a[offset];
}

jit.prepare(putPair);
for (let i = 0; i < 20; ++i) {
    const a = [];
    a.push(1, 2);
    putPair(a, i % 2 ? 0 : 2, i);
}
jit.compile(putPair);

// CHECK-FUNCTION: putPair
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Packed
// CHECK: AppendElements
// CHECK-NOT: BranchElementsKind
// CHECK: LoadElementsLength
// CHECK: LoadElementsCapacity
// CHECK: AppendElements
// CHECK-NOT: CheckElements
// CHECK: LoadElementChecked

const pairs = [];
for (let i = 0; i < 1000; i += 2) {
    if (putPair(pairs, i, i) !== i || pairs[i + 1] !== i + 1 || pairs.length !== i + 2) throw new Error("bad pair");
}

// Growing a holey array through an alias can switch to dictionary storage.
function readAfterPush(a, b) {
    const first = a[0];
    b.push(first + 1);
    return first + a[2];
}

jit.prepare(readAfterPush);
for (let i = 0; i < 20; ++i) {
    const a = [i, , 2];
    readAfterPush(a, a);
}
jit.compile(readAfterPush);

// CHECK-FUNCTION: readAfterPush
// CHECK-PASS: frame initialization
// CHECK: CheckElements Holey
// CHECK: AppendElements
// CHECK: CheckElements Holey

const sparse = [1, , 2];
sparse.length = 40000;
if (readAfterPush(sparse, sparse) !== 3 || sparse[40000] !== 2) throw new Error("bad sparse push");
