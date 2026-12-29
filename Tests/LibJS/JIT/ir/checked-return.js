// Accessing a property checks that the element is an object. Both the
// nullish test and the conversion of an empty return value are redundant
// on paths that passed that check.
function choose(a) {
    const x = a[0];
    if (x.value) return x;
    return undefined;
}

function first(a) {
    return choose(a);
}

function defaulted(a) {
    const x = a[0];
    return x.value ? (x ?? null) : -1;
}

for (const f of [first, defaulted]) {
    jit.prepare(f);
    for (let i = 0; i < 20; ++i) f([{ value: i % 2 }]);
    jit.compile(f);
}

// CHECK-FUNCTION: first
// CHECK-PASS: check elimination
// CHECK: [[ELEMENT:v[0-9]+]] = LoadElementAt Packed
// CHECK: CheckObject ([[ELEMENT]])
// CHECK-NOT: EmptyToUndefined
// CHECK: Phi ([[ELEMENT]], #undefined)

// CHECK-FUNCTION: defaulted
// CHECK-PASS: check elimination
// CHECK: CheckObject
// CHECK-NOT: BranchNullish
// CHECK: Return

const object = { value: true };
if (first([object]) !== object || defaulted([object]) !== object) throw new Error("Wrong selected object");
if (first([{ value: false }]) !== undefined || defaulted([{ value: false }]) !== -1)
    throw new Error("Wrong other value");
