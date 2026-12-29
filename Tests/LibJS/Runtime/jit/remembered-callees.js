// JIT code that calls many functions from one place remembers how to call them. It has to forget that when their code goes
// away.

const callAll = (table, value) => {
    let sum = 0;
    for (let i = 0; i < table.length; ++i) {
        const f = table[i];
        sum += f(value);
    }
    return sum;
};

// Functions with code of their own, so that no call site knows which one it calls.
function makeTable(source = i => `return value * ${i} + 1;`) {
    return Array.from({ length: 16 }, (_, i) => new Function("value", source(i)));
}

function compileTable(table, value) {
    for (const f of [callAll, ...table]) jit.prepare(f);
    for (let i = 0; i < 5; ++i) callAll(table, value);
    for (const f of [...table, callAll]) jit.compile(f);
    // The calls after the first of each function use what the first remembered.
    for (let i = 0; i < 3; ++i) callAll(table, value);
}

const expectedSum = value => value * 120 + 16;

test("calls remember the code of their callees until it goes away", () => {
    const table = makeTable();
    compileTable(table, 2);
    if (!jit.enabled || jit.forcesExits || jit.forcesDiscards) return;
    // NB: This does not use filter(), since discarding the code of that would forget the functions as well.
    const countRemembered = () => {
        let count = 0;
        for (let i = 0; i < table.length; ++i) count += jit.remembersCallee(table[i]) ? 1 : 0;
        return count;
    };
    // NB: Two functions may share the place where they are remembered, and compiles may still end on other threads.
    const countRememberedAfterCalls = () => {
        for (const f of table) jit.compile(f);
        jit.compile(callAll);
        for (let i = 0; i < 3; ++i) callAll(table, i);
        return countRemembered();
    };
    expect(countRememberedAfterCalls()).toBeGreaterThan(8);
    jit.discard(table[0]);
    expect(countRemembered()).toBe(0);
    expect(countRememberedAfterCalls()).toBeGreaterThan(8);
    gc();
    expect(countRemembered()).toBe(0);
    expect(callAll(table, 3)).toBe(expectedSum(3));
});

test("callees whose code is discarded and compiled again", () => {
    const table = makeTable();
    compileTable(table, 2);
    for (let round = 0; round < 3; ++round) {
        for (const f of table) {
            jit.discard(f);
            expect(callAll(table, round)).toBe(expectedSum(round));
            jit.compile(f);
            expect(callAll(table, round)).toBe(expectedSum(round));
        }
        // All at once, so that there is nothing left to forget after the first.
        for (const f of table) jit.discard(f);
        expect(callAll(table, round)).toBe(expectedSum(round));
        for (const f of table) jit.compile(f);
        for (let i = 0; i < 3; ++i) expect(callAll(table, i)).toBe(expectedSum(i));
    }
});

test("callees whose code is flushed", () => {
    const table = makeTable();
    compileTable(table, 2);
    for (const layer of ["jit", undefined]) {
        flushCode(layer);
        for (let i = 0; i < 3; ++i) expect(callAll(table, i)).toBe(expectedSum(i));
        compileTable(table, 3);
        for (let i = 0; i < 3; ++i) expect(callAll(table, i)).toBe(expectedSum(i));
    }
});

test("functions that take the place of collected ones", () => {
    for (let round = 0; round < 4; ++round) {
        const table = makeTable(i => `return value * ${i} + ${round};`);
        compileTable(table, 1);
        expect(callAll(table, 5)).toBe(5 * 120 + 16 * round);
        table.length = 0;
        gc();
    }
});

test("callees that leave their code for good while callers remember it", () => {
    const table = makeTable(i => `return value.number * ${i} + 1;`);
    compileTable(table, { number: 2 });
    for (const value of [{ other: 0, number: 3 }, { number: 1.5 }, { a: 0, b: 0, number: 4 }, { number: 2 }])
        for (let i = 0; i < 3; ++i) expect(callAll(table, value)).toBe(expectedSum(value.number));
});

test("callees of other realms", () => {
    const other = createRealm();
    const source = "Array.from({ length: 16 }, (_, i) => new Function('value', `return this === globalThis ? ${i} : -1`))";
    const tables = [(0, eval)(source), other.eval(source)];
    const mixed = tables[0].map((f, i) => (i % 2 ? f : tables[1][i]));
    for (const table of [...tables, mixed]) {
        compileTable(table, 0);
        expect(callAll(table, 0)).toBe(120);
    }
    // The global object that a function without a receiver gets is the one of its realm.
    const globals = [globalThis, other];
    const readers = [0, 1].map(i => globals[i].eval("Array.from({ length: 8 }, () => new Function('return this'))"));
    const callEach = table => {
        const results = [];
        for (let i = 0; i < table.length; ++i) {
            const f = table[i];
            results.push(f());
        }
        return results;
    };
    const both = readers.flat();
    for (const f of [callEach, ...both]) jit.prepare(f);
    for (let i = 0; i < 5; ++i) callEach(both);
    for (const f of [...both, callEach]) jit.compile(f);
    for (let i = 0; i < 3; ++i) {
        const results = callEach(both);
        for (let j = 0; j < 8; ++j) expect(results[j]).toBe(globalThis);
        for (let j = 8; j < 16; ++j) expect(results[j]).toBe(other.eval("globalThis"));
    }
});

test("callees with more parameters than what callers remember has room for", () => {
    const names = Array.from({ length: 65537 }, (_, i) => `p${i}`);
    const table = makeTable(i => `return value * ${i} + 1;`);
    // NB: As a 16-bit number, the count of the parameters would be the one of the arguments. The call before it leaves
    //     other values where the arguments that are not passed go.
    const fillStack = new Function(...names, "return p65536;");
    const sevens = names.map(() => 7);
    table[2] = value => value * 2 + 1 + fillStack.apply(null, sevens) - 7;
    table[3] = new Function(...names, "return p65536 === undefined ? p0 * 3 + 1 : -1;");
    compileTable(table, 2);
    for (let i = 0; i < 5; ++i) expect(callAll(table, i)).toBe(expectedSum(i));
});
