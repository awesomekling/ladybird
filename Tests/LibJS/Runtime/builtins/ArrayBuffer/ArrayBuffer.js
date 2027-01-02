test("basic functionality", () => {
    expect(ArrayBuffer).toHaveLength(1);
    expect(ArrayBuffer.name).toBe("ArrayBuffer");
    expect(ArrayBuffer.prototype.constructor).toBe(ArrayBuffer);
    expect(new ArrayBuffer()).toBeInstanceOf(ArrayBuffer);
    expect(typeof new ArrayBuffer()).toBe("object");
});

test("ArrayBuffer constructor must be invoked with 'new'", () => {
    expect(() => {
        ArrayBuffer();
    }).toThrowWithMessage(TypeError, "ArrayBuffer constructor must be called with 'new'");
});

test("ArrayBuffer size limit", () => {
    expect(() => {
        new ArrayBuffer(2 ** 53);
    }).toThrowWithMessage(RangeError, "Invalid array buffer length");
});

test("invalid ArrayBuffer maximum size option", () => {
    expect(() => {
        new ArrayBuffer(10, { maxByteLength: -1 });
    }).toThrowWithMessage(RangeError, "Index must be a positive integer");
});

test("ArrayBuffer size exceeds maximum size", () => {
    expect(() => {
        new ArrayBuffer(10, { maxByteLength: 5 });
    }).toThrowWithMessage(RangeError, "ArrayBuffer byte length of 10 exceeds the max byte length of 5");
});

for (const Constructor of [ArrayBuffer, SharedArrayBuffer]) {
    test(`${Constructor.name} looks up the prototype after checking the maximum length`, () => {
        let lookups = 0;
        const prototype = Object.create(Constructor.prototype);
        const newTarget = new Proxy(function () {}, {
            get(target, key) {
                expect(key).toBe("prototype");
                ++lookups;
                return prototype;
            },
        });

        const construct = length => Reflect.construct(Constructor, [length, { maxByteLength: 8 }], newTarget);
        expect(() => construct(9)).toThrow(RangeError);
        expect(lookups).toBe(0);
        const buffer = construct(4);
        expect(lookups).toBe(1);
        expect(Object.getPrototypeOf(buffer)).toBe(prototype);
        expect(buffer.byteLength).toBe(4);
        expect(buffer.maxByteLength).toBe(8);
    });
}
