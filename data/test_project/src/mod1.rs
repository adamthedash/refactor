use crate::mod2::print_hello;

use std;
use std::os::{
    self,
    fd::{self, AsFd, FromRawFd, *},
};

use {std::alloc, std::panic};

/// Doc comment
/// Doc comment 2
#[derive(Debug)]
pub struct Hello {
    pub name: String,
}

pub struct There;

impl Hello {
    pub fn hello(&self) {
        print_hello(&self.name);
    }
}
