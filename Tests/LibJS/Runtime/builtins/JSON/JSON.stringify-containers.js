test("integers", () => {
    const numbers = [
        0, 7, 10, 42, 99, 100, 101, 999, 1000, 12345, 99999, 100000, 2147483647, -1, -10, -99, -100, -2147483648,
    ];
    expect(JSON.stringify(numbers)).toBe(
        "[0,7,10,42,99,100,101,999,1000,12345,99999,100000,2147483647,-1,-10,-99,-100,-2147483648]"
    );
    expect(JSON.stringify({ a: 100, b: -7 })).toBe('{"a":100,"b":-7}');
});

test("arrays of primitives", () => {
    const array = [1, -0, 1.5, NaN, Infinity, "x", 'q"q', "back\\slash", "\n", true, false, null, undefined];
    expect(JSON.stringify(array)).toBe('[1,0,1.5,null,null,"x","q\\"q","back\\\\slash","\\n",true,false,null,null]');
    expect(JSON.stringify([() => {}, Symbol("s")])).toBe("[null,null]");
    expect(JSON.stringify([[], [[]], [1, [2, [3]]], {}])).toBe("[[],[[]],[1,[2,[3]]],{}]");
});

test("a character that needs escaping at every position of strings of every short length", () => {
    for (let length = 1; length <= 40; ++length) {
        for (let position = 0; position < length; ++position) {
            for (const special of ['"', "\\", "\n", "\u001f"]) {
                const string = "a".repeat(position) + special + "b".repeat(length - position - 1);
                const escaped = { '"': '\\"', "\\": "\\\\", "\n": "\\n", "\u001f": "\\u001f" }[special];
                const expected = '"' + "a".repeat(position) + escaped + "b".repeat(length - position - 1) + '"';
                expect(JSON.stringify(string)).toBe(expected);
                expect(JSON.stringify([string])).toBe("[" + expected + "]");
                expect(JSON.stringify({ k: string })).toBe('{"k":' + expected + "}");
            }
        }
        const plain = " ~".repeat(length).slice(0, length);
        expect(JSON.stringify(plain)).toBe('"' + plain + '"');
    }
});

test("indentation of nested objects and arrays", () => {
    const value = { a: 1, b: [1, "x", { c: null, d: [] }, []], e: {}, f: { g: undefined }, h: [[2]] };
    expect(JSON.stringify(value, null, 2)).toBe(
        '{\n  "a": 1,\n  "b": [\n    1,\n    "x",\n    {\n      "c": null,\n      "d": []\n    },\n    []\n  ],\n' +
            '  "e": {},\n  "f": {},\n  "h": [\n    [\n      2\n    ]\n  ]\n}'
    );
    expect(JSON.stringify([{ a: 1 }, { b: "q" }], null, "--")).toBe(
        '[\n--{\n----"a": 1\n--},\n--{\n----"b": "q"\n--}\n]'
    );
    expect(JSON.stringify({ a: undefined, b: () => {} }, null, 2)).toBe("{}");
});

test("the same object twice is not a cycle", () => {
    const shared = { x: [1] };
    expect(JSON.stringify([shared, shared, { a: shared, b: shared }])).toBe(
        '[{"x":[1]},{"x":[1]},{"a":{"x":[1]},"b":{"x":[1]}}]'
    );

    let deep = { leaf: true };
    for (let i = 0; i < 300; ++i) deep = i % 2 ? { child: deep, list: [i, [shared]] } : [deep, shared];
    const text = JSON.stringify([deep, deep]);
    expect(JSON.stringify(JSON.parse(text))).toBe(text);
});

test("cycles throw before any code runs a second time", () => {
    const object = { list: [1, { inner: {} }] };
    object.list[1].inner.back = object;
    expect(() => JSON.stringify(object)).toThrow(TypeError);

    const array = [];
    array.push([[array]]);
    expect(() => JSON.stringify(array)).toThrow(TypeError);

    let calls = 0;
    const withToJSON = {
        first: {
            toJSON() {
                ++calls;
                return 1;
            },
        },
    };
    withToJSON.self = { wrapper: [withToJSON] };
    expect(() => JSON.stringify(withToJSON)).toThrow(TypeError);
    expect(calls).toBe(1);

    let getterCalls = 0;
    const withGetter = { plain: 1 };
    Object.defineProperty(withGetter, "getter", {
        enumerable: true,
        get() {
            ++getterCalls;
            return 2;
        },
    });
    withGetter.self = [{ again: withGetter }];
    expect(() => JSON.stringify(withGetter)).toThrow(TypeError);
    expect(getterCalls).toBe(1);

    // A cycle that is longer than the number of objects that may wait for their cycle check.
    const first = {};
    let last = first;
    const append = (container, value) => {
        if (Array.isArray(container)) container.push(value);
        else container.next = value;
    };
    for (let i = 0; i < 200; ++i) {
        const next = i % 3 ? {} : [];
        append(last, next);
        last = next;
    }
    expect(JSON.stringify(first).length).toBeGreaterThan(200);
    append(last, first);
    expect(() => JSON.stringify(first)).toThrow(TypeError);
    expect(() => JSON.stringify(first, null, 1)).toThrow(TypeError);
});

test("an array that a toJSON method changes", () => {
    const shrinking = [0, 1, 2, 3];
    shrinking[0] = {
        toJSON() {
            shrinking.length = 2;
            return "shrunk";
        },
    };
    expect(JSON.stringify(shrinking)).toBe('["shrunk",1,null,null]');

    const growing = [0, 1, 2];
    growing[0] = {
        toJSON() {
            growing.push("more");
            growing[1] = { late: true };
            return "grew";
        },
    };
    expect(JSON.stringify(growing)).toBe('["grew",{"late":true},2]');

    const holey = [0, 1, 2];
    holey[0] = {
        toJSON() {
            delete holey[1];
            return "holey";
        },
    };
    expect(JSON.stringify(holey)).toBe('["holey",null,2]');
});

test("a cycle that code hides after it made it", () => {
    const array = [];
    let calls = 0;
    array.push({
        toJSON() {
            calls++;
            array[0] = 1;
            return array;
        },
    });
    expect(() => JSON.stringify(array)).toThrow(TypeError);
    expect(calls).toBe(1);
    expect(array[0]).toBe(1);

    const object = {};
    Object.defineProperty(object, "self", {
        enumerable: true,
        configurable: true,
        get() {
            Object.defineProperty(object, "self", { value: 1, enumerable: true });
            return object;
        },
    });
    expect(() => JSON.stringify(object)).toThrow(TypeError);
    expect(object.self).toBe(1);

    const outer = [1];
    const inner = {
        get outer() {
            Object.defineProperty(inner, "outer", { value: 2, enumerable: true });
            return outer;
        },
    };
    outer.push(inner);
    expect(() => JSON.stringify(outer)).toThrow(TypeError);

    const fresh = [
        {
            toJSON() {
                return [1, 2];
            },
        },
        { nested: [3] },
    ];
    expect(JSON.stringify(fresh)).toBe('[[1,2],{"nested":[3]}]');
});

test("a cycle after a long string", () => {
    const array = ["x".repeat(200000)];
    array.push(array);
    expect(() => JSON.stringify(array)).toThrow(TypeError);
});

test("serializing edited records reuses only rows with unchanged primitive values", () => {
    const row = (id, value) => ({ id, value });
    const data = Array.from({ length: 10 }, (_, i) => row(i, "a"));
    const check = () => {
        const expected = "[" + data.map(({ id, value }) =>
            '{"id":' + id + ',"value":' + JSON.stringify(value) + "}"
        ).join(",") + "]";
        expect(JSON.stringify(data)).toBe(expected);
        expect(JSON.stringify({ label: "list", data })).toBe('{"label":"list","data":' + expected + "}");
        expect(JSON.stringify([data, data])).toBe("[" + expected + "," + expected + "]");
    };
    check();
    check();
    data[2].value = 'a"\n☀';
    data[7].value = -0;
    data[9].value = false;
    check();
    data.splice(4, 1);
    check();
    data.push(row(11, null));
    check();
    data.shift();
    data[2].value = "changed";
    check();
    data[0].value = "longer first row";
    data[4].value = "🚀";
    check();
    data[4].value = "";
    data[6].value = true;
    check();
    data[1] = data[0];
    check();
    data.pop();
    check();
    gc();
    check();
    check();
    const before = JSON.stringify(data);
    expect(collectGarbageOnEveryAllocation(() => JSON.stringify(data))).toBe(before);
    expect(JSON.stringify(data, ["id"])).toBe(JSON.stringify(data.map(({ id }) => ({ id }))));
    expect(JSON.stringify(data, null, 2).includes("\n  {")).toBeTrue();
    expect(JSON.stringify(data)).toBe(before);
});

test("a cached record still observes accessors, toJSON and cycles", () => {
    const row = x => ({ x });
    const data = Array.from({ length: 10 }, (_, i) => row(i));
    JSON.stringify(data);
    JSON.stringify(data);
    let calls = 0;
    Object.defineProperty(data[7], "x", {
        get() {
            ++calls;
            data[8].x = 42;
            return 21;
        },
    });
    const text = JSON.stringify(data);
    expect(calls).toBe(1);
    expect(text.includes('{"x":21},{"x":42}')).toBeTrue();
    data[7] = row(7);
    JSON.stringify(data);
    data[3].x = { toJSON: key => key };
    expect(JSON.stringify(data).includes('{"x":"x"}')).toBeTrue();
    data[3].x = data;
    expect(() => JSON.stringify(data)).toThrow(TypeError);
    data[3].x = 1n;
    expect(() => JSON.stringify(data)).toThrow(TypeError);
});

test("serialized record ranges stay with their own result across nested calls", () => {
    const rows = Array.from({ length: 10 }, (_, n) => ({ n, s: "☀" }));
    const others = rows.map(({ n }) => ({ n, s: "other" }));
    const expected = JSON.stringify(rows);
    const nested = JSON.stringify(others);
    for (const prefix of ["", "🚀", "x".repeat(20000)]) {
        const wrapped = JSON.stringify({ prefix, rows, end: 42 });
        expect(JSON.parse(wrapped).rows).toEqual(rows);
        expect(JSON.stringify(rows)).toBe(expected);
    }
    const value = {
        rows,
        get end() {
            expect(JSON.stringify(others)).toBe(nested);
            return 42;
        },
    };
    expect(JSON.stringify(value)).toBe('{"rows":' + expected + ',"end":42}');
    expect(JSON.stringify(others)).toBe(nested);
    expect(JSON.stringify(rows)).toBe(expected);

    const circular = { rows };
    circular.next = circular;
    expect(() => JSON.stringify(circular)).toThrow(TypeError);
    expect(JSON.stringify(rows)).toBe(expected);
    expect(JSON.parse(expected)).toEqual(rows);
});
