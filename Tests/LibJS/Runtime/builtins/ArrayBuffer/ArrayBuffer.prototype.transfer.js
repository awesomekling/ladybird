describe("errors", () => {
    test("called on non-ArrayBuffer object", () => {
        expect(() => {
            ArrayBuffer.prototype.transfer(Symbol.hasInstance);
        }).toThrowWithMessage(TypeError, "Not an object of type ArrayBuffer");
    });

    test("called on SharedArrayBuffer object", () => {
        expect(() => {
            ArrayBuffer.prototype.transfer.call(new SharedArrayBuffer());
        }).toThrowWithMessage(TypeError, "The array buffer object cannot be a SharedArrayBuffer");
    });

    test("detached buffer", () => {
        let buffer = new ArrayBuffer(5);
        detachArrayBuffer(buffer);

        expect(() => {
            buffer.transfer();
        }).toThrowWithMessage(TypeError, "ArrayBuffer is detached");
    });
});

const readBuffer = buffer => {
    let array = new Uint8Array(buffer, 0, buffer.byteLength / Uint8Array.BYTES_PER_ELEMENT);
    let values = [];

    for (let value of array) {
        values.push(Number(value));
    }

    return values;
};

const writeBuffer = (buffer, values) => {
    let array = new Uint8Array(buffer, 0, buffer.byteLength / Uint8Array.BYTES_PER_ELEMENT);
    array.set(values);
};

describe("normal behavior", () => {
    test("old buffer is detached", () => {
        let buffer = new ArrayBuffer(5);
        let newBuffer = buffer.transfer();

        expect(buffer.detached).toBeTrue();
        expect(newBuffer.detached).toBeFalse();
    });

    test("resizability is preserved", () => {
        let buffer = new ArrayBuffer(5, { maxByteLength: 10 });
        let newBuffer = buffer.transfer();

        expect(buffer.resizable).toBeTrue();
        expect(newBuffer.resizable).toBeTrue();
    });

    test("data is transferred", () => {
        let buffer = new ArrayBuffer(5);
        writeBuffer(buffer, [1, 2, 3, 4, 5]);

        let newBuffer = buffer.transfer();
        const values = readBuffer(newBuffer);

        expect(values).toEqual([1, 2, 3, 4, 5]);
    });

    test("length may be limited", () => {
        let buffer = new ArrayBuffer(5);
        writeBuffer(buffer, [1, 2, 3, 4, 5]);

        let newBuffer = buffer.transfer(3);
        const values = readBuffer(newBuffer);

        expect(values).toEqual([1, 2, 3]);
    });
});

test("transferring detaches all existing views", () => {
    for (const method of ["transfer", "transferToFixedLength"]) {
        const buffer = new ArrayBuffer(4);
        const bytes = new Uint8Array(buffer);
        const tail = new Uint8Array(buffer, 2);
        const view = new DataView(buffer);
        bytes[2] = 42;

        const moved = new Uint8Array(buffer[method]());
        expect(bytes.length).toBe(0);
        expect(tail[0]).toBeUndefined();
        expect(() => view.getUint8(2)).toThrow(TypeError);
        bytes[2] = 0;
        expect(moved[2]).toBe(42);
    }
});

test("a transfer cannot expose bytes discarded by shrinking a resizable buffer", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    writeBuffer(buffer, [1, 2, 3, 4]);

    expect(() => buffer.transfer(9)).toThrow(RangeError);
    expect(buffer.detached).toBeFalse();
    const smaller = buffer.transfer(2);
    expect(smaller.maxByteLength).toBe(8);
    expect(readBuffer(smaller)).toEqual([1, 2]);

    const larger = smaller.transfer(6);
    expect(readBuffer(larger)).toEqual([1, 2, 0, 0, 0, 0]);
    const empty = larger.transfer(0);
    empty.resize(4);
    expect(readBuffer(empty)).toEqual([0, 0, 0, 0]);
});

test("growing a fixed buffer preserves its bytes and zeroes the rest", () => {
    const buffer = new ArrayBuffer(3);
    const view = new Uint8Array(buffer);
    view.set([1, 2, 3]);

    expect(() => buffer.transfer(2 ** 32 + 1)).toThrow(RangeError);
    expect(view[2]).toBe(3);
    const larger = buffer.transfer(5);
    expect(view.length).toBe(0);
    expect(readBuffer(larger)).toEqual([1, 2, 3, 0, 0]);
    const moved = new Uint8Array(larger.transfer(65537));
    expect(moved[2]).toBe(3);
    expect(moved[65536]).toBe(0);
});
