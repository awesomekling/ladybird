const importing = name => `import("./counter-module.js?${name}").then(({ address }) => imported.push(address))`;
let open;
const gate = new Promise(resolve => (open = resolve));
gate.then(new Function(importing("job-of-a-string")));
(async () => {
    await gate;
    const { address } = await import("./counter-module.js?async-function");
    imported.push(address);
})();
document.addEventListener("listener", new Function(importing("listener-of-a-string")));
setTimeout(`window.functionOfTimer = () => ${importing("function-of-a-timer")}`, 0);
export const { address: expectedAddress } = await import("./counter-module.js?expected");
export const inEval = eval(`() => ${importing("eval")}`);
export const startTimer = () => setTimeout(importing("string-of-a-timer"), 100);
export { open };
