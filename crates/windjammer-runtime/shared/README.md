# windjammer-shared

The parts of [Windjammer](https://github.com/jeffreyfriedman/windjammer) that a compiled program and the interpreter must do
alike: the capability model, raw sockets, the `durable fn` journal and a few OS-specific file operations. The compiler
(`windjammer`) and the runtime library (`windjammer-runtime`) both depend on it, so each has one implementation.

It is an internal crate: its API changes with the compiler, in any release.
