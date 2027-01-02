export let state = "waits";
export const readState = () => state;
state = await new Promise(resolve => setTimeout(resolve, 0, "waited"));
