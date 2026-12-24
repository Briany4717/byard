# What Glowjar's tests open

`stockroom` is a project as big as a real one, for the tests that open, draw, search and
edit one, and `kit` is the package it depends on. They began as a copy of
`examples/inventory` and stay as they are: the tests point at their lines, their elements
and their texts, so an example can change its look and no test of Glowjar notices.

The Rust files are only there to be seen in the project's tree. Nothing builds them.
