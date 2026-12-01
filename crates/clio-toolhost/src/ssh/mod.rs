//! SSH through an agent of Clio's own: the person's keys stay outside every jail, each limited
//! to the hosts the person accepted, and a jail reaches them only through the filter.

pub mod agent;
pub mod filter;
pub mod hosts;
