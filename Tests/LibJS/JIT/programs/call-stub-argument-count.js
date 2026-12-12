// Alternate callees at each site. A short call must clear leftover slots from the longer
// call while arguments.length and rest parameters still see only the arguments passed.
"use strict";
function count(a, b, c, d) {
    return arguments.length * 100 + (a ?? 1) + (b ?? 2) + (c ?? 3) + (d ?? 4);
}

function rest(a, ...others) {
    return (a ?? 5) + others.length * 10 + (others[4] ?? 6);
}

function invoke(f) {
    return f(1, 2, 3, 4, 5, 6) + f() + f(9) + f(4, 3, 2, 1);
}

const functions = [count, rest, count.bind(null), Math.hypot];
let sum = 0;
for (let i = 0; i < 4000; ++i) sum += Math.trunc(invoke(functions[i % functions.length]));
print(sum);
