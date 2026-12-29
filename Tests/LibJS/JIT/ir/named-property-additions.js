// REQUIRES: inline-allocation

// Only consecutive additions to the same object can share a shape store.
// Both objects must have their current shape when the keys are collected.
function makePair(x, y) {
    const a = {};
    const b = {};
    a.x = x;
    b.x = y;
    b.y = x;
    a.y = y;
    const keys = Object.keys(a);
    a.other = b;
    return [a, keys];
}
jit.prepare(makePair);
for (let i = 0; i < 10; ++i) makePair(i, i + 1);
jit.compile(makePair);
const [a, keys] = makePair(1, 2);
if (keys.join() !== "x,y" || Object.keys(a).join() !== "x,y,other") throw new Error("wrong shape");
if (a.x !== 1 || a.y !== 2 || a.other.x !== 2 || a.other.y !== 1) throw new Error("wrong fields");

// CHECK-FUNCTION: makePair
// CHECK-PASS: frame initialization
// CHECK: [[A:v\d+]] = AllocateObject
// CHECK: [[B:v\d+]] = AllocateObject
// CHECK: AddNamed +0 to {{.*}} ([[B]],
// CHECK-NEXT: AddNamed +1 to {{.*}} ([[B]],
// CHECK-NEXT: AddNamed +1 to {{.*}} ([[A]],
// CHECK: CallIntrinsic ObjectKeys
// CHECK: AddNamed +2 to {{.*}} ([[A]],
