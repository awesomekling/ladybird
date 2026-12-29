// A successful unsigned capacity check rules out negative indices,
// so the strict signed comparison already covers the length check.
function readBelowLength(a, i) {
    if (i < a.length) return a[i];
    return 0;
}

function readThroughLength(a, i) {
    if (i <= a.length) return a[i];
    return 0;
}

const items = [1, 2, 3];
for (const read of [readBelowLength, readThroughLength]) {
    jit.prepare(read);
    for (let i = 0; i < 32; ++i) read(items, i % items.length);
    jit.compile(read);
    if (read(items, 1) !== 2 || read(items, -1) !== undefined) throw new Error("bad element");
}

if (readBelowLength(items, 3) !== 0 || readThroughLength(items, 3) !== undefined) throw new Error("bad end");

// CHECK-FUNCTION: readBelowLength
// CHECK-PASS: frame initialization
// CHECK: BranchInt32LessThan
// CHECK: [[CAP:v[0-9]+]]:int32 = LoadElementsCapacity
// CHECK-NEXT: CheckBounds ({{v[0-9]+}}, [[CAP]])

// CHECK-FUNCTION: readThroughLength
// CHECK-PASS: frame initialization
// CHECK: CheckBothBounds
