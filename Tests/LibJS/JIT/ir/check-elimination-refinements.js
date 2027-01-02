// A shape check that an earlier one in the loop makes redundant is removed, and the property load after it uses the
// earlier check's value, so it moves out of the loop only behind that check.

function total(object, count) {
    let sum = 0;
    for (let i = 0; i < count; ++i) {
        if (i > 0) {
            sum = (sum + object.x) | 0;
            sum = (sum + object.y) | 0;
        }
    }
    return sum;
}
jit.prepare(total);
for (let i = 0; i < 10; ++i) total({ x: i, y: 1 }, 10);
jit.compile(total);

// CHECK-FUNCTION: total
// CHECK-PASS: loop invariant code motion
// CHECK: [[CHECKED:v[0-9]+]] = CheckShape
// CHECK: LoadNamed +0 ([[CHECKED]],
// CHECK-NOT: CheckShape
// CHECK: LoadNamed +1 ([[CHECKED]],
// CHECK-NOT: CheckShape
// CHECK: loop:

// The value of object.x reaches the loop unchanged on one back edge.
// A store on another one prevents reusing the initial load in the loop.
function sumAndUpdate(object, count) {
    let sum = object.x;
    while (count > 0) {
        sum += object.x;
        --count;
        if (count & 1) continue;
        object.x = count;
    }
    return sum;
}

jit.prepare(sumAndUpdate);
for (let i = 0; i < 10; ++i) sumAndUpdate({ x: i }, i);
jit.compile(sumAndUpdate);

// CHECK-FUNCTION: sumAndUpdate
// CHECK-PASS: check elimination
// CHECK: LoadNamed
// CHECK: loop:
// CHECK: LoadNamed

if (sumAndUpdate({ x: 7 }, 6) !== 33) throw new Error("Reused the initial value through a store");
