// Keyed accesses are made of small nodes: a check of the elements kind,
// the element counts, bounds checks against them, the load or store, and
// for holey elements a check for a hole. Sites that speculation does not
// cover branch on the elements kinds and keys their feedback saw, and take
// the slow path for anything else. Reads that have seen missing elements
// on ordinary arrays exit on unexpected receivers until the first exit.

function sum(a) {
    let s = 0;
    for (let i = 0; i <= a.length; i++) {
        const v = a[i];
        if (v !== undefined) s += v;
    }
    return s;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum([1, 2, 3]);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: frame initialization
// CHECK: CheckArray
// CHECK: LoadElementsLength
// CHECK: CheckNonNegativeInt32
// CHECK-NOT: CallSlowPath GetLength
// CHECK: BranchElementsKind Packed
// CHECK: LoadElementsCapacity
// CHECK-NEXT: BranchIndexInBothBounds
// CHECK: LoadElementAt Packed
// CHECK: cold:
// CHECK: Exit SlowPath
// CHECK-NOT: CallSlowPath GetByValue

function get(o, k) {
    return o[k];
}
jit.prepare(get);
const object = { a: 1, b: 2, c: 3 };
for (let i = 0; i < 10; ++i) get(object, "abc"[i % 3]);
jit.compile(get);

// CHECK-FUNCTION: get
// CHECK-PASS: frame initialization
// CHECK-NOT: BranchElementsKind
// CHECK: ProbeKeyedCache cache
// CHECK: cold:
// CHECK-NEXT: CallSlowPath GetByValue

function set(o, k, v) {
    o[k] = v;
}
jit.prepare(set);
for (let i = 0; i < 10; ++i) set(object, "abc"[i % 3], i);
jit.compile(set);

// CHECK-FUNCTION: set
// CHECK-PASS: frame initialization
// CHECK: ProbeKeyedStore cache
// CHECK-NEXT: BranchBool

function character(s, i) {
    return s[i];
}
jit.prepare(character);
for (let i = 0; i < 10; ++i) character("hello", i % 5);
jit.compile(character);

// CHECK-FUNCTION: character
// CHECK-PASS: frame initialization
// CHECK: BranchString
// CHECK: StringAddress
// CHECK: BranchResolvedString
// CHECK: StringLength
// CHECK-NEXT: BranchInt32GreaterThanEquals
// CHECK: BranchIndexInBounds
// CHECK: LoadStringCodeUnit
// CHECK: SingleCharacterString

// Typed arrays of floats load doubles, which become numbers.

function float(a, i) {
    return a[i];
}
jit.prepare(float);
const floats = new Float64Array([0.5, 1.5, 2.5]);
for (let i = 0; i < 10; ++i) float(floats, i % 3);
jit.compile(float);

// CHECK-FUNCTION: float
// CHECK-PASS: frame initialization
// CHECK: CheckElements TypedArray(Float64)
// CHECK: LoadTypedArrayLength
// CHECK: CheckBounds
// CHECK: LoadElementAt TypedArray(Float64)
// CHECK-NEXT: BoxFloat64

// Stores into typed arrays check that values are numbers and convert them to the kind of the elements.

function storeNumber(a, i, v) {
    a[i] = v;
}
jit.prepare(storeNumber);
const integers = new Int32Array(4);
for (let i = 0; i < 10; ++i) storeNumber(integers, i % 4, i + 0.5);
jit.compile(storeNumber);

// CHECK-FUNCTION: storeNumber
// CHECK-PASS: frame initialization
// CHECK: [[INTEGER:v[0-9]+]]:int32 = CheckNumberToInt32
// CHECK: CheckElements TypedArray(Int32)
// CHECK: CheckBounds
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK-SAME: [[INTEGER]]

// Stores that exited for a value that is no number take numbers of their kind once recompiled, and leave other values
// to the slow path.

function store(a, i, v) {
    a[i] = v;
}
jit.prepare(store);
for (let i = 0; i < 10; ++i) store(integers, i % 4, i);
jit.compile(store);
store(integers, 0, "x");
jit.discard(store);
jit.compile(store);

// CHECK-FUNCTION: store
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind TypedArray(Int32)
// CHECK: BranchInt32Value
// CHECK: UnboxInt32
// CHECK: BranchIndexInBounds
// CHECK: StoreElementAt TypedArray(Int32)

// Stores to the index of the next element append like push does, where the
// array has room for it.

function append(a, v) {
    a[a.length] = v;
}
jit.prepare(append);
for (let i = 0; i < 10; ++i) append([1, 2, 3], i);
jit.compile(append);

// CHECK-FUNCTION: append
// CHECK-PASS: frame initialization
// CHECK: CheckArray
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK: CheckNonNegativeInt32
// CHECK: BranchElementsKind Packed
// CHECK: BranchIndexInBounds ({{v[0-9]+}}, [[LENGTH]])
// CHECK: BranchInt32StrictlyEquals ({{v[0-9]+}}, [[LENGTH]])
// CHECK: CheckAppendableArray
// CHECK: LoadElementsCapacity
// CHECK-NEXT: BranchIndexInBounds
// CHECK: AppendElement

// The path that grows the array need not test a constant index for its sign.
function writeThird(a, v) {
    a[2] = v;
}
jit.prepare(writeThird);
for (let i = 0; i < 10; ++i) writeThird([1, 2], i);
jit.compile(writeThird);

// CHECK-FUNCTION: writeThird
// CHECK-PASS: frame initialization
// CHECK: BranchIndexInBounds (#i32:2,
// CHECK: CallArrayPush
// CHECK-COUNT-0: BranchInt32GreaterThanEquals

const pair = [1, 2];
writeThird(pair, 3);
writeThird(pair, 4);
if (pair.length !== 3 || pair[2] !== 4) throw new Error("constant index append");

// Holey elements check for holes.

function holey(a, i) {
    return a[i];
}
jit.prepare(holey);
const holes = [1, , 3];
for (let i = 0; i < 10; ++i) holey(holes, i % 2 ? 0 : 2);
jit.compile(holey);

// CHECK-FUNCTION: holey
// CHECK-PASS: frame initialization
// CHECK: CheckElements Holey
// CHECK: [[ITEM:v[0-9]+]] = LoadElementAtChecked ({{v[0-9]+}}, {{v[0-9]+}}) [fs
// CHECK-NEXT: CheckNotHole ([[ITEM]])

if (holey(holes, 2) !== 3 || holey(holes, 1) !== undefined) throw new Error("hole after bounds check");

// A hole must resume at the load. A present value of the wrong type must
// resume at its use, with the loaded value in the frame.
function addOne(a, i) {
    return a[i] + 1;
}
function readField(a, i) {
    return a[i].n;
}
const objects = [{ n: 1 }, , { n: 3 }];
jit.prepare(addOne);
jit.prepare(readField);
for (let i = 0; i < 10; ++i) {
    addOne(holes, i & 2);
    readField(objects, i & 2);
}
jit.compile(addOne);
jit.compile(readField);

// CHECK-FUNCTION: addOne
// CHECK-PASS: frame initialization
// CHECK: [[INTEGER:v[0-9]+]] = LoadElementAtChecked
// CHECK-NEXT: CheckNotHole ([[INTEGER]])
// CHECK-NEXT: CheckInt32 ([[INTEGER]])

// CHECK-FUNCTION: readField
// CHECK-PASS: frame initialization
// CHECK: [[OBJECT:v[0-9]+]] = LoadElementAtChecked
// CHECK-NEXT: CheckNotHole ([[OBJECT]])
// CHECK-NEXT: CheckObject ([[OBJECT]])

if (addOne(holes, 2) !== 4 || readField(objects, 2) !== 3) throw new Error("unexpected element value");
if (!Number.isNaN(addOne(holes, 1)) || !jit.exitSites(addOne)[0].startsWith("OutOfBounds@"))
    throw new Error("wrong exit for a hole");
objects[2] = "present";
if (readField(objects, 2) !== undefined || !jit.exitSites(readField)[0].startsWith("NotObject@"))
    throw new Error("wrong exit for a present element");

// Both accesses share the same kind check and element count. The loop guard
// covers a[i], but a[i + 1] still needs its own bounds check.

function pairs(a, n) {
    let s = 0;
    for (let i = 0; i < n; i++) s = (s + a[i] + a[i + 1]) | 0;
    return s;
}
jit.prepare(pairs);
for (let i = 0; i < 10; ++i) pairs([1, 2, 3, 4], 3);
jit.compile(pairs);

// CHECK-FUNCTION: pairs
// CHECK-PASS: graph building
// CHECK-COUNT-2: CheckElements Packed
// CHECK-PASS: loop invariant code motion
// CHECK: [[OBJECT:v[0-9]+]] = CheckElements Packed
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = CellAddress ([[OBJECT]])
// CHECK-NEXT: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength ([[ADDRESS]])
// CHECK-NEXT: [[STORAGE:v[0-9]+]]:pointer = LoadElementsStorage ([[ADDRESS]])
// CHECK-NEXT: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity ([[STORAGE]], [[ADDRESS]])
// CHECK-NEXT: [[BOUND:v[0-9]+]]:int32 = Uint32Min ([[LENGTH]], [[CAPACITY]])
// CHECK: CheckLoopLimit ({{v[0-9]+}}, [[BOUND]])
// CHECK: loop:
// CHECK: Int32LessThan ([[INDEX:v[0-9]+]],
// CHECK-NOT: CheckBounds
// CHECK: LoadElementAt Packed ([[STORAGE]], [[INDEX]], [[ADDRESS]])
// CHECK-NOT: CheckElements
// CHECK-NOT: LoadElementsLength
// CHECK: [[NEXT:v[0-9]+]]:int32 = CheckBounds ({{v[0-9]+}}, [[BOUND]])
// CHECK-NEXT: LoadElementAt Packed ([[STORAGE]], [[NEXT]], {{v[0-9]+}})

// The load can check an index against both length and capacity when nothing else needs the counts.

function second(a) {
    return a[1];
}
jit.prepare(second);
for (let i = 0; i < 10; ++i) second([1, 2, 3]);
jit.compile(second);

// CHECK-FUNCTION: second
// CHECK-PASS: frame initialization
// CHECK: CheckElements Packed
// CHECK-NOT: LoadElementsLength
// CHECK-NOT: LoadElementsCapacity
// CHECK: LoadElementAtChecked ({{v[0-9]+}}, #i32:1) [fs

if (second([1, 2]) !== 2 || second([]) !== undefined) throw new Error("element at constant index");

// Both cache hits and misses must store a constant, including a cell
// relocated while the compiled code is live.
function setConstants(o, k) {
    o.x = "named";
    o[k] = "keyed";
}
jit.prepare(setConstants);
for (let i = 0; i < 32; ++i) setConstants({ ["shape" + i]: 1 }, "abc"[i % 3]);
jit.compile(setConstants);

// CHECK-FUNCTION: setConstants
// CHECK-PASS: frame initialization
// CHECK: ProbePropertyStore
// CHECK: ProbeKeyedStore

gc();
const target = { x: 0, a: 0 };
setConstants(target, "a");
if (target.x !== "named" || target.a !== "keyed") throw new Error("Wrong stored constants");
let seen;
const accessor = {
    set x(value) {
        seen = value;
    },
};
setConstants(accessor, "missing");
if (seen !== "named" || accessor.missing !== "keyed") throw new Error("Wrong constants on cache miss");
