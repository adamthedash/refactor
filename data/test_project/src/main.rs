use crate::mod1::Hello;

mod mod1;
mod mod2;

fn main() {
    let hello = Hello {
        name: "Adam".to_string(),
    };
    hello.hello();
}
