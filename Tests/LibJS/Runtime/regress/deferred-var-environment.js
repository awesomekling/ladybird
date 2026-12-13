test("an early return can skip captured var bindings without changing the environment of the other path", () => {
    function make(input, value) {
        if ((value = input.value) !== null && value !== undefined) {
            var count = value;
            var step = input.step;
            return () => (count += step);
        }
        return value;
    }

    for (let i = 0; i < 100; ++i) expect(make({ value: null })).toBeNull();
    expect(make({})).toBeUndefined();
    const first = make({ value: 40, step: 2 });
    const second = make({ value: 10, step: -1 });
    gc();
    expect(first()).toBe(42);
    expect(second()).toBe(9);
    expect(first()).toBe(44);
});

test("a guard can observe a hoisted variable and an early return can read it", () => {
    function read(input) {
        if (input && !x) {
            var x = input;
            return () => x;
        }
        return x;
    }

    expect(read(42)()).toBe(42);
    expect(read(false)).toBeUndefined();
});

test("branches may rejoin before a closure captures a var binding", () => {
    function lookup(hit, skip, value) {
        if (hit) return value + 1;
        if (skip) return -1;
        var cached = value;
        return () => ++cached;
    }

    expect(lookup(true, false, 40)).toBe(41);
    expect(lookup(false, true, 40)).toBe(-1);
    expect(lookup(false, false, 40)()).toBe(41);
});

test("paths that touch the same binding separately share its initialization", () => {
    function make(enabled, flag) {
        if (!enabled) return false;
        if (flag) {
            var value = 42;
        } else {
            expect(value).toBeUndefined();
            value = 10;
        }
        return () => value;
    }

    expect(make(false, true)).toBeFalse();
    expect(make(true, true)()).toBe(42);
    expect(make(true, false)()).toBe(10);
});

test("an early closure sees the original value after the function returns", () => {
    function make(flag) {
        if (flag) return () => x;
        var x = 1;
        return () => x;
    }

    expect(make(true)()).toBeUndefined();
    expect(make(false)()).toBe(1);
});
