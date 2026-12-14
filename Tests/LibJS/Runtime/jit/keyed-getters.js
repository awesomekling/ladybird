test("keyed getters use the receiver and return to the correct instruction", () => {
    const key = Symbol("key");
    let calls = 0;
    const prototype = {
        get named() {
            ++calls;
            return this.value;
        },
        get [key]() {
            ++calls;
            if (this.fail) throw this;
            return this.value + 1;
        },
    };
    const object = { __proto__: prototype, value: 41, fail: false };

    function read(receiver, property) {
        try {
            return receiver[property] + 1;
        } catch (error) {
            return error === receiver ? -1 : -2;
        }
    }

    for (let i = 0; i < 100; ++i) {
        expect(read(object, "named")).toBe(42);
        expect(read(object, key)).toBe(43);
    }
    object.fail = true;
    expect(read(object, key)).toBe(-1);
    expect(read(object, "named")).toBe(42);
    Object.defineProperty(prototype, key, { value: 98 });
    expect(read(object, key)).toBe(99);
    expect(calls).toBe(202);
    const map = new Map([[0, 1]]);
    for (let i = 0; i < 100; ++i) expect(read(map, "size")).toBe(2);
});
