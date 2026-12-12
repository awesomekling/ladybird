// Alternate between the call stub and its runtime fallback. The latter reads the caller's
// frame, including arguments changed since entry and constants of an inlined caller.
function combine(a, b, c, d) {
    return a + 2 * b + 3 * c + 4 * d;
}
const proxy = new Proxy(combine, {
    apply(target, receiver, args) {
        return target(...args) + 1;
    },
});

function invoke(f, a, b) {
    "use strict";
    b += 10;
    return f(b, 7, a, a);
}

function outer(f, i) {
    return invoke(f, i, i + 1);
}

let sum = 0;
for (let i = 0; i < 4000; ++i) {
    const f = i % 2 ? proxy : combine;
    sum += invoke(f, i, i + 1) + outer(f, i);
}
print(sum);
