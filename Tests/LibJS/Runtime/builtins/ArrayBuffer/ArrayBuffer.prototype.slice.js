describe("errors", () => {
    test("called on SharedArrayBuffer object", () => {
        expect(() => {
            ArrayBuffer.prototype.slice.call(new SharedArrayBuffer());
        }).toThrowWithMessage(TypeError, "The array buffer object cannot be a SharedArrayBuffer");
    });
});

test("single parameter", () => {
    const buffer = new ArrayBuffer(16);
    const fullView = new Int32Array(buffer);

    // modify some value that we can check in the sliced buffer
    fullView[3] = 7;

    // slice the buffer and use a new int32 view to perform basic checks
    const slicedBuffer = buffer.slice(12);
    const slicedView = new Int32Array(slicedBuffer);

    expect(slicedView).toHaveLength(1);
    expect(slicedView[0]).toBe(7);
});

test("both parameters", () => {
    const buffer = new ArrayBuffer(16);
    const fullView = new Int32Array(buffer);

    // modify some value that we can check in the sliced buffer
    fullView[1] = 12;

    // slice the buffer and use a new int32 view to perform basic checks
    const slicedBuffer = buffer.slice(4, 8);
    const slicedView = new Int32Array(slicedBuffer);

    expect(slicedView).toHaveLength(1);
    expect(slicedView[0]).toBe(12);
});

test("the species getter can shrink the source before returning ArrayBuffer", () => {
    const buffer = new ArrayBuffer(6, { maxByteLength: 8 });
    new Uint8Array(buffer).set([1, 2, 3, 4, 5, 6]);
    buffer.constructor = {
        get [Symbol.species]() {
            buffer.resize(3);
            return ArrayBuffer;
        },
    };

    const result = buffer.slice(1, 5);
    expect(result.resizable).toBeFalse();
    expect([...new Uint8Array(result)]).toEqual([2, 3, 0, 0]);
});

test("the species getter can detach the source even for an empty slice", () => {
    const buffer = new ArrayBuffer(4);
    buffer.constructor = {
        get [Symbol.species]() {
            buffer.transfer();
            return ArrayBuffer;
        },
    };

    expect(() => buffer.slice(0, 0)).toThrow(TypeError);
});

test("a custom species keeps the bytes beyond the copied range", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    new Uint8Array(buffer).fill(1);
    const result = new ArrayBuffer(5);
    new Uint8Array(result).fill(2);
    buffer.constructor = {
        [Symbol.species]: function (length) {
            expect(length).toBe(4);
            buffer.resize(2);
            return result;
        },
    };

    expect(buffer.slice()).toBe(result);
    expect([...new Uint8Array(result)]).toEqual([1, 1, 2, 2, 2]);
});
