// fixture: the two switch declarations of the interpreter runner
pub struct Switches {
    #[arg(long, env = "WJ_FOR_MUT_LOWER", hide = true, action = clap::ArgAction::SetTrue, default_value = "true")]
    pub for_mut_lower: bool,
    #[arg(long, env = "WJ_JIT_INLINE_STEP", hide = true, action = clap::ArgAction::SetTrue, default_value = "true")]
    pub jit_inline_step: bool,
}
