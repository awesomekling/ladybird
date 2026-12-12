// Keep the call site polymorphic so it cannot inline a single bound function.
// The call stub should forward the bound receiver, including when preparing
// an environment, and leave the caller's operands intact on fallback.
function add(a, b) {
    return this.base + a + b;
}
function capture(a, b) {
    const read = () => this.base + a;
    return read() - b;
}
function strict(a, b) {
    "use strict";
    return this === null ? a * b : -1;
}
function sloppy(a) {
    return typeof this === "object" ? this.valueOf() + a : -1;
}
function fail(a) {
    throw this.base + a;
}
const functions = [
    add.bind({ base: 10 }),
    add.bind({ base: 20 }),
    capture.bind({ base: 30 }),
    strict.bind(null),
    sloppy.bind(7),
    add.bind({ base: 40 }).bind({ base: 50 }),
    add.bind({ base: 60 }, 7),
    Math.max.bind(null),
    fail.bind({ base: 70 }),
];
function invoke(f, i) {
    return f(i, 3);
}
let sum = 0;
for (let i = 0; i < 4000; ++i) {
    try {
        sum += invoke(functions[i % functions.length], i);
    } catch (value) {
        sum -= value;
    }
}
print(sum);
