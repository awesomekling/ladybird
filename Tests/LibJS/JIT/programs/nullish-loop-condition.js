// A nullish loop condition can share the tag check at the start of
// the body. A different tag must still take the original exit.
function sum(node) {
    let result = 0;
    while (node != null) {
        if (node.value < 0) break;
        result += node.value;
        node = node.next;
    }
    return result;
}

const last = { value: 3, next: null };
const head = { value: 2, next: last };
jit.prepare(sum);
for (let i = 0; i < 32; ++i) sum(head);
jit.compile(sum);

for (const tail of [null, undefined, { value: -1 }, { value: 4, next: null }, false]) {
    last.next = tail;
    console.log(sum(head));
}
