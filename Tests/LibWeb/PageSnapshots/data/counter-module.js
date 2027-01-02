export let count = 0;
export const increase = () => ++count;
export default class Counter {}
export const address = import.meta.url.slice(import.meta.url.lastIndexOf("/") + 1);
(window.runs ??= []).push(address);
