// Name each case so cargo and CI can run either backend or the entire suite.
// The fixture is explicit: parallel tests never change the process environment.
macro_rules! backend_specs {
    ($filesystem:expr, $sqlite:expr; $($case:ident),+ $(,)?) => {
        mod filesystem {
            $(#[test] fn $case() { super::$case($filesystem); })+
        }
        mod sqlite {
            $(#[test] fn $case() { super::$case($sqlite); })+
        }
    };
}
