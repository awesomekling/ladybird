// The methods of Map, Set, WeakMap and WeakSet that look up, add and remove entries become calls of their runtime
// helpers where the call sites saw only them. The helpers exit where the builtin would throw for the receiver or
// for a key that cannot be held weakly.

function toggle(set, key) {
    return set.has(key) ? set.delete(key) : set.add(key) === set;
}
jit.prepare(toggle);
const set = new Set([1]);
for (let i = 0; i < 10; ++i) toggle(set, i & 3);
jit.compile(toggle);

// CHECK-FUNCTION: toggle
// CHECK-PASS: graph building
// CHECK: [[HAS:v[0-9]+]] = CallIntrinsic SetPrototypeHas ([[SET:v[0-9]+]], [[KEY:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK: [[DELETE:v[0-9]+]] = CallIntrinsic SetPrototypeDelete ([[SET]], [[KEY]])
// CHECK-NEXT: BranchTaggedEquals ([[DELETE]], #empty) -> [[DELETE_COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[DELETE_COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath
// CHECK: [[ADD:v[0-9]+]] = CallIntrinsic SetPrototypeAdd ([[SET]], [[KEY]])
// CHECK-NEXT: BranchTaggedEquals ([[ADD]], #empty) -> [[ADD_COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[ADD_COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath

function remember(weakMap, weakSet, map, key) {
    if (!weakSet.has(key)) weakSet.add(key);
    weakMap.set(key, weakMap.has(key));
    map.delete(key);
    map.getOrInsert(key, weakSet);
    const value = weakMap.get(key);
    weakMap.delete(key);
    weakSet.delete(key);
    return weakMap.getOrInsert(key, value);
}
jit.prepare(remember);
const keys = [{}, {}, {}];
for (let i = 0; i < 10; ++i) remember(new WeakMap(), new WeakSet(), new Map(), keys[i % 3]);
jit.compile(remember);

// CHECK-FUNCTION: remember
// CHECK-PASS: graph building
// CHECK: CallIntrinsic WeakSetPrototypeHas ([[WEAK_SET:v[0-9]+]], [[KEY:v[0-9]+]])
// CHECK: CallIntrinsic WeakSetPrototypeAdd ([[WEAK_SET]], [[KEY]])
// CHECK: [[HAS:v[0-9]+]] = CallIntrinsic WeakMapLookup ([[WEAK_MAP:v[0-9]+]], [[KEY]])
// CHECK: CallIntrinsic WeakMapPrototypeSet ([[WEAK_MAP]], [[KEY]], {{v[0-9]+}})
// CHECK: CallIntrinsic MapPrototypeDelete ([[MAP:v[0-9]+]], [[KEY]])
// CHECK: CallIntrinsic MapPrototypeGetOrInsert ([[MAP]], [[KEY]], [[WEAK_SET]])
// CHECK: CallIntrinsic WeakMapLookup ([[WEAK_MAP]], [[KEY]])
// CHECK: CallIntrinsic WeakMapPrototypeDelete ([[WEAK_MAP]], [[KEY]])
// CHECK: CallIntrinsic WeakSetPrototypeDelete ([[WEAK_SET]], [[KEY]])
// CHECK: CallIntrinsic WeakMapPrototypeGetOrInsert ([[WEAK_MAP]], [[KEY]], {{v[0-9]+}})

// The size getters of Map and Set are called through their helpers too, after the check of the receiver's shape.
// They are lookups, which exit where the helpers decline.

function sizes(map, set) {
    return map.size + set.size;
}
jit.prepare(sizes);
for (let i = 0; i < 10; ++i) sizes(new Map([[i, i]]), new Set([i]));
jit.compile(sizes);

// CHECK-FUNCTION: sizes
// CHECK-PASS: graph building
// CHECK-COUNT-0: CheckAccessorFunction
// CHECK: [[MAP_SIZE:v[0-9]+]] = CallIntrinsic MapPrototypeSize ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[MAP_SIZE]], #empty) -> [[MAP_COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[MAP_COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath
// CHECK: [[SET_SIZE:v[0-9]+]] = CallIntrinsic SetPrototypeSize ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[SET_SIZE]], #empty) -> [[SET_COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[SET_COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath

console.log(toggle(set, 2), remember(new WeakMap(), new WeakSet(), new Map(), keys[0]), sizes(new Map(), set));
