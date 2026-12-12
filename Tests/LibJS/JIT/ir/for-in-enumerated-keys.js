// A for-in loop's keyed loads and hasOwnProperty() calls of its key get the
// loop's property iterator cache and the key's index as inputs, so code
// generation can find the property at the offset the cache has for the key.

function count(o) {
    let n = 0;
    for (const k in o) if (o.hasOwnProperty(k) && o[k] != null) n++;
    return n;
}
// The key index is the property offset for the first object. Hidden keys,
// indexed properties and keys on the prototype need different handling.
const ordered = { a: 1, b: null, c: 2 };
const hidden = { a: 1, b: null, c: 2 };
Object.defineProperty(hidden, "b", { enumerable: false });
const indexed = { 0: null, a: 1 };
const inherited = { __proto__: { b: 1 }, a: null };
jit.prepare(count);
for (let i = 0; i < 10; ++i) {
    count(ordered);
    count(hidden);
    count(indexed);
    count(inherited);
}
jit.compile(count);
if (count(ordered) !== 2 || count(hidden) !== 2 || count(indexed) !== 1 || count(inherited) !== 0)
    throw new Error("Wrong property for enumerated key");

// CHECK-FUNCTION: count
// CHECK-PASS: enumerated keys
// CHECK: [[CACHED:v[0-9]+]] = OpenPropertyIteration
// CHECK: [[HIT:v[0-9]+]] = RefineNotTaggedEquals ([[CACHED]], #empty)
// CHECK: [[MISS:v[0-9]+]] = CallSlowPath GetObjectPropertyIterator
// CHECK: [[KEYS:v[0-9]+]] = Phi ([[HIT]], [[MISS]])
// CHECK: [[CACHE:v[0-9]+]]:pointer = CellAddress ([[KEYS]])
// CHECK: [[KEY:v[0-9]+]] = LoadPropertyIteratorKey ([[CACHE]], [[INDEX:v[0-9]+]])
// CHECK: ProbeHasOwnProperty ({{v[0-9]+}}, [[KEY]], [[CACHE]], [[INDEX]])
// CHECK: ProbeKeyedCache cache {{[0-9]+}} ({{v[0-9]+}}, [[KEY]], [[CACHE]], [[INDEX]])
