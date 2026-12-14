test("cached getter calls preserve the receiver and return to the property read", () => {
    const prototype = {
        get result() {
            if (this.fail) throw this;
            return this.value * 2;
        },
    };
    const a = { __proto__: prototype, value: 3, fail: false };
    const b = { __proto__: prototype, value: 5, fail: true };
    function read(object) {
        try {
            return object.result + 1;
        } catch (error) {
            return error === object ? -1 : -2;
        }
    }

    for (let i = 0; i < 10; ++i) {
        expect(read(a)).toBe(7);
        expect(read(b)).toBe(-1);
    }
    b.fail = false;
    expect(read(b)).toBe(11);
    Object.defineProperty(prototype, "result", {
        get: function (unused) {
            return unused === undefined ? this.value : 0;
        },
    });
    for (let i = 0; i < 10; ++i) expect(read(b)).toBe(6);
});

test("cached own getters use the current closure", () => {
    function make(value) {
        return {
            get result() {
                return value;
            },
        };
    }
    const objects = [make(13), make(42)];
    for (let i = 0; i < 20; ++i) expect(objects[i % 2].result).toBe(i % 2 ? 42 : 13);
});
