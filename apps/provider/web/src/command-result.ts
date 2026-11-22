export function is_command_failure(error: unknown): boolean {
    // jco represents wasi:cli/run's result<(), ()> error as a unit payload.
    return error instanceof Error
        && Object.hasOwn(error, "payload")
        && (error as Error & { payload: unknown }).payload === undefined;
}
