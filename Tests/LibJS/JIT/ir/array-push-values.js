// Array.prototype.push of several values appends them all inline where the
// elements have room for them, and calls the runtime for each otherwise.

function fill(n) {
    const a = [];
    for (let i = 0; i < n; ++i) a.push(i, -i, 0);
    return a;
}
jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill(20);
jit.compile(fill);
const values = fill(50);
if (values.length !== 150) throw new Error("wrong length");
for (let i = 0; i < 50; ++i) {
    if (values[3 * i] !== i || values[3 * i + 1] !== -i || values[3 * i + 2] !== 0) throw new Error("wrong element");
}

// CHECK-FUNCTION: fill
// CHECK-PASS: graph building
// CHECK: [[CHECKED:v[0-9]+]] = CheckAppendableArray ([[RECEIVER:v[0-9]+]], {{v[0-9]+}})
// CHECK-NEXT: [[ARRAY:v[0-9]+]]:pointer = CellAddress ([[CHECKED]])
// CHECK-NEXT: [[SIZE:v[0-9]+]]:int32 = LoadElementsLength ([[ARRAY]])
// CHECK-NEXT: [[LENGTH:v[0-9]+]]:int32 = CheckNonNegativeInt32 ([[SIZE]])
// CHECK-NEXT: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity ([[ARRAY]])
// CHECK-NEXT: [[ROOM:v[0-9]+]]:int32 = Int32WrappingSub ([[CAPACITY]], [[LENGTH]])
// CHECK-NEXT: BranchInt32GreaterThanEquals ([[ROOM]], #i32:3) -> [[FITS:b[0-9]+]], [[GROW:b[0-9]+]]
// CHECK: [[FITS]] <- {{b[0-9]+}}:
// CHECK: [[NEW:v[0-9]+]]:int32 = AppendElements ([[ARRAY]], [[LENGTH]],
// CHECK-NEXT: BoxInt32 ([[NEW]])
// CHECK: [[GROW]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: CallArrayPush ([[CHECKED]],
// CHECK-NEXT: CallArrayPush ([[CHECKED]],
// CHECK-NEXT: CallArrayPush ([[CHECKED]],

// A push that needs more than one group of stores, both with room for all
// the values and with a call to grow the array.
function append(a, b, c, d, e, f, g, h, i) {
    return a.push(b, c, d, e, f, g, h, i);
}
jit.prepare(append);
const room = Array.from({ length: 32 }, (_, i) => i);
for (let i = 0; i < 10; ++i) {
    room.length = 1;
    append(room, i, 1, 2, 3, 4, 5, 6, 7);
}
jit.compile(append);

for (const a of [room, []]) {
    const start = a.length;
    const length = append(a, 0, 1, 2, 3, 4, 5, 6, 7);
    if (length !== start + 8 || a.length !== length) throw new Error("wrong length");
    for (let i = 0; i < 8; ++i) {
        if (a[start + i] !== i) throw new Error("wrong element");
    }
}
