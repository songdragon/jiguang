Refactor the Fake provider in `crates/jiguang-platform/src/providers/fake.rs`. Move the
bounded reading and decoding of script entries into a private `fake/script.rs` module.
Both internally constructed turns and loaded scripts should still use the same entry
representation. `ScriptedModel::load` should open the file, delegate decoding, and keep
its signature. Preserve the exact 4 MiB maximum, rejection before JSON parsing when the
size is above that bound, the Fake script error prefix, and model error/turn order. Keep
the runtime adapter and execution logic in `fake.rs`. Add focused coverage of the size
boundary or error propagation. Keep dependencies and public behavior unchanged.
