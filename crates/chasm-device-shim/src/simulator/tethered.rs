//! A process that ends with the shim, however the shim ends.
//!
//! It is started by a small shell script that holds the other end of a pipe.
//! The pipe closes when it is let go of here or when the shim dies, even if
//! it is killed, and the script then ends the process. So nobody has to
//! know the process's number, which would be another's once it has ended.

use std::io;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// Starts its arguments and ends them at the end of its input. If they end
/// first, so does it.
const SCRIPT: &str = r#"
exec 3<&0 </dev/null
"$@" 3<&- &
process=$!
{ read -r _ <&3; kill "$process"; } >/dev/null 2>&1 &
watch=$!
exec 3<&-
wait "$process"
kill "$watch" 2>/dev/null
"#;

/// Ends the process when dropped.
pub struct Tether(#[allow(dead_code)] ChildStdin);

/// Waits for the process when dropped. Its [`Tether`] must have gone before
/// if it doesn't end by itself.
pub struct Tethered(Child);

/// Starts `command`, a program and its arguments.
pub fn spawn(command: &[&str]) -> io::Result<(Tether, Tethered, ChildStdout)> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", SCRIPT, "sh"])
        .args(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (input, output) = (child.stdin.take(), child.stdout.take());
    let input = input.expect("it was asked for");
    let output = output.expect("it was asked for");
    Ok((Tether(input), Tethered(child), output))
}

impl Drop for Tethered {
    fn drop(&mut self) {
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read};

    use chasm_core::os::process_alive;

    use super::*;

    #[test]
    fn it_ends_with_its_tether() {
        let script = "echo $$; exec sleep 1000";
        let (tether, process, output) = spawn(&["/bin/sh", "-c", script]).unwrap();
        let mut output = BufReader::new(output);
        let mut pid = String::new();
        output.read_line(&mut pid).unwrap();
        let pid = pid.trim().parse().unwrap();
        assert!(process_alive(pid));
        drop(tether);
        // Both ends, or this would hang.
        output.read_to_end(&mut Vec::new()).unwrap();
        drop(process);
        assert!(!process_alive(pid));
    }

    #[test]
    fn it_may_end_by_itself() {
        let (tether, process, mut output) = spawn(&["/bin/echo", "a  b", "$c"]).unwrap();
        let mut said = String::new();
        output.read_to_string(&mut said).unwrap();
        assert_eq!(said, "a  b $c\n");
        drop(process);
        drop(tether);
    }
}
