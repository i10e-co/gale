//! Dev calls go through the original, internal declaration. This keeps even
//! recursive calls, saved function values and captured closures dispatchable.

use inkwell::AtomicOrdering;
use inkwell::module::Linkage;
use inkwell::values::{BasicMetadataValueEnum, BasicValue, FunctionValue, PointerValue};

use crate::generator::Gen;

impl<'ctx> Gen<'ctx> {
    pub fn dev_root(&self) -> PointerValue<'ctx> {
        let root = self.module.add_global(self.ptr_t(), None, "gale_dev_root");
        root.set_initializer(&self.null());
        root.as_pointer_value()
    }

    /// Fill in the dispatch stub and return a fresh function for the real
    /// body. Keep it internal until after generation: external linkage during
    /// lowering means borrowed native parameters, not owned Gale parameters.
    pub fn dev_stub(&self, root: PointerValue<'ctx>, stub: FunctionValue<'ctx>, slot: usize) -> FunctionValue<'ctx> {
        self.b.position_at_end(self.ctx.append_basic_block(stub, "entry"));
        let ptr = self.ptr_t();
        let cell = self.load(ptr.into(), root).into_pointer_value();
        let table = self.load(ptr.into(), cell);
        let inst = table.as_instruction_value().unwrap();
        inst.set_alignment(self.td.get_abi_alignment(&ptr)).unwrap();
        inst.set_atomic_ordering(AtomicOrdering::Acquire).unwrap();
        // The host publishes a complete immutable table with a release store.
        let addr = self.offset(table.into_pointer_value(), slot as u64 * self.size_of(ptr.into()));
        let target = self.load(ptr.into(), addr).into_pointer_value();
        let ty = stub.get_type();
        let args: Vec<BasicMetadataValueEnum> = stub.get_param_iter().map(Into::into).collect();
        let call = self.b.build_indirect_call(ty, target, &args, "").unwrap();
        match call.try_as_basic_value().basic() {
            Some(v) => self.b.build_return(Some(&v)).unwrap(),
            None => self.b.build_return(None).unwrap(),
        };
        self.module.add_function(&format!("gale_dev_impl_{slot}"), ty, Some(Linkage::Internal))
    }
}
