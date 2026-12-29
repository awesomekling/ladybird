// Calls of many functions from the same places, which JIT code makes with what it remembers about each function.

const strict = (function () {
    "use strict";
    return [
        function () {
            return this === undefined ? 1 : 2;
        },
        function (a) {
            return a === undefined ? 3 : a;
        },
        function (a, b, c) {
            return `${a} ${b} ${c}`;
        },
        function () {
            return arguments.length;
        },
        function (a) {
            return typeof this + a;
        },
        (a, b) => a + b,
        function (a, ...rest) {
            return rest.length;
        },
        function (a) {
            if (a === 13) throw new Error("thirteen");
            return a;
        },
    ];
})();

const sloppy = [
    function () {
        return this === globalThis ? "global" : typeof this;
    },
    function (a) {
        arguments[0] = 5;
        return a;
    },
    function (a) {
        return () => a;
    },
    function* (a) {
        yield a;
    },
    async function (a) {
        return a;
    },
    class {},
    Math.max,
    function (a) {
        return a;
    }.bind(null, "bound"),
];

// The same code with different environments.
function makeCounter(start) {
    let count = start;
    return () => ++count;
}
const counters = Array.from({ length: 5000 }, (_, i) => makeCounter(i));

function show(value) {
    if (typeof value === "function") return `function returning ${value()}`;
    if (typeof value === "object" && value !== null) return Object.prototype.toString.call(value);
    return String(value);
}

function callAll(table, receiver, ...args) {
    const results = [];
    for (let i = 0; i < table.length; ++i) {
        const f = table[i];
        for (const call of [
            () => f(),
            () => f(...args),
            () => f(args[0]),
            () => f(args[0], args[1]),
            () => f(args[0], args[1], args[2]),
            () => f.call(receiver, args[0]),
        ]) {
            try {
                results.push(show(call()));
            } catch (error) {
                results.push(`${error.name}`);
            }
        }
    }
    return results.join(",");
}

function callDirectly(table, a, b) {
    let result = "";
    for (let round = 0; round < 3; ++round) {
        for (let i = 0; i < table.length; ++i) {
            const f = table[i];
            const object = { f };
            try {
                result += show(f()) + show(f(a)) + show(f(a, b)) + show(f(a, b, a, b)) + show(object.f(a));
            } catch (error) {
                result += error.name;
            }
        }
    }
    return result;
}

function sumCounters(from, to) {
    let sum = 0;
    for (let i = from; i < to; ++i) sum += counters[i]();
    return sum;
}

for (let round = 0; round < 40; ++round) {
    const lines = [
        callAll(strict, "text", round, 2, 3),
        callAll(sloppy, 1, round, 2, 3),
        callDirectly(strict, round, "b"),
        callDirectly(sloppy, round, "b"),
        sumCounters(0, 5000),
        sumCounters(1000, 1100),
    ];
    if (round % 8 === 5) console.log(lines.join("\n"));
    // A collection may free the functions of the round before, and new ones may take their place.
    if (typeof gc === "function" && round % 5 === 0) gc();
    for (let i = round; i < counters.length; i += 7) counters[i] = makeCounter(-i);
}

// Functions whose code leaves for the interpreter in the middle of a call, and is thrown away and compiled again.
const changing = [
    x => {
        "use strict";
        return x.value + 1;
    },
    x => {
        const doubled = x.value * 2;
        return doubled + (x.missing ?? 0);
    },
    x => (x.value > 3 ? x.value - 1 : -x.value),
];
const inputs = [{ value: 1 }, { value: 2.5 }, { value: "three" }, { other: 0, value: 4 }, { value: 5n, missing: 1n }];
function callChanging(input, count) {
    let result;
    for (let i = 0; i < count; ++i) {
        try {
            result = changing[i % 3](input);
        } catch (error) {
            result = error.name;
        }
    }
    return String(result);
}
for (const input of inputs) {
    const results = [];
    for (const count of [300, 1, 2, 3, 300, 2]) results.push(callChanging(input, count));
    for (const earlier of inputs) results.push(callChanging(earlier, 3), callChanging(earlier, 2));
    console.log(results.join(","));
}

// Functions that call each other until the stack is full.
const table = [
    n => 1 + table[(n + 1) & 3](n + 1),
    n => 1 + table[(n + 1) & 3](n + 1),
    n => 1 + table[(n + 1) & 3](n + 1),
    n => 1 + table[(n + 1) & 3](n + 1),
];
for (let i = 0; i < 5; ++i) {
    try {
        table[0](0);
        console.log("returned");
    } catch (error) {
        console.log(error.name);
    }
}
