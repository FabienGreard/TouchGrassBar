export function validAccountName(name: string) {
  const length = name.trim().length;
  return length > 0 && length <= 32 && !/\p{Cc}/u.test(name);
}
