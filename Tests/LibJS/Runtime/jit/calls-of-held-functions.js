// Calls that an inlined function makes of the functions that its arguments hold, for arguments that hot code knows.

function wrap(func) {
    const wrapper = a => b => func(a, b);
    wrapper.arity = 2;
    wrapper.func = func;
    return wrapper;
}

function call(wrapper, a, b) {
    return wrapper.arity === 2 ? wrapper.func(a, b) : wrapper(a)(b);
}

// Makes the call in call() see many callees.
function mixCallees() {
    for (let i = 0; i < 200; ++i) call(wrap(new Function("a", "b", `return a * ${i} + b`)), i, 1);
}

function repeat(f) {
    let result;
    for (let i = 0; i < 3000; ++i) result = f(i);
    return result;
}

test("functions that are replaced", () => {
    mixCallees();
    const add = wrap((a, b) => a + b);
    const pair = wrap((a, b) => [a, b]);
    const f = x => call(pair, call(add, x, 1), x);
    expect(repeat(f)).toEqual([3000, 2999]);
    add.func = (a, b) => a - b;
    expect(f(5)).toEqual([4, 5]);
    expect(repeat(f)).toEqual([2998, 2999]);
    add.func = 1;
    expect(() => f(5)).toThrow(TypeError);
    add.arity = 1;
    expect(f(5)).toEqual([6, 5]);
    expect(repeat(f)).toEqual([3000, 2999]);
    Object.defineProperty(pair, "func", { get: () => (a, b) => a * b });
    expect(f(5)).toBe(30);
});

test("the receiver, the arguments and the stack of the calls", () => {
    mixCallees();
    const self = wrap(function (a) {
        return [this === self, arguments.length, a];
    });
    const f = x => call(self, x, 1);
    expect(repeat(f)).toEqual([true, 2, 2999]);

    const thrower = wrap(function thrown(a) {
        if (a === 5000) throw new Error("at last");
        return a;
    });
    const g = x => call(thrower, x, 1);
    expect(repeat(g)).toBe(2999);
    let error;
    try {
        g(5000);
    } catch (e) {
        error = e;
    }
    expect(error.message).toBe("at last");
    const lines = error.stack.split("\n").slice(1, 4);
    expect(lines[0].includes("thrown")).toBeTrue();
    expect(lines[1].includes("call")).toBeTrue();
    expect(lines[2].includes("at g ")).toBeTrue();
});

test("functions that capture variables, call each other and recurse", () => {
    mixCallees();
    const makers = ["div", "span"].map(tag => wrap((facts, children) => [tag, facts, children]));
    const [div, span] = makers;
    const view = x => call(div, x, call(span, x, null));
    expect(repeat(view)).toEqual(["div", 2999, ["span", 2999, null]]);

    const capturing = wrap((a, b) => () => a + b);
    const h = x => call(capturing, x, 1)();
    expect(repeat(h)).toBe(3000);

    const depth = wrap((n, sum) => (n === 0 ? sum : call(depth, n - 1, sum + n)));
    const k = () => call(depth, 20, 0);
    expect(repeat(k)).toBe(210);
});
