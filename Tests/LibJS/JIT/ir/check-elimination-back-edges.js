// The entry knows both properties. Only the value of y survives every back edge,
// including the one taken after a write to x.
function accumulate(object, count) {
    let sum = object.x + object.y;
    for (let i = 0; i < count; ++i) {
        sum += object.x + object.y;
        if (i & 1) continue;
        object.x = i;
    }
    return sum;
}

jit.prepare(accumulate);
for (let i = 0; i < 10; ++i) accumulate({ x: i, y: 1 }, 6);
jit.compile(accumulate);
if (accumulate({ x: 3, y: 1 }, 6) !== 21) throw new Error("Used a stale property value");

// CHECK-FUNCTION: accumulate
// CHECK-PASS: check elimination
// CHECK-COUNT-2: LoadNamed +0
// CHECK-COUNT-1: LoadNamed +1
