$p = 'x:\Kaval\crates\worktrees\src\lib.rs'
$c = [System.IO.File]::ReadAllText($p)

$nl = [environment]::NewLine

# Fix 1: .output() is a Future; await it before .map()
$old1 = '.output()' + $nl + '            .map(|o| o.status.success())'
$new1 = '.output()' + $nl + '            .await' + $nl + '            .map(|o| o.status.success())'
if (-not $c.Contains($old1)) { Write-Output 'OLD1 NOT FOUND' } else { $c = $c.Replace($old1, $new1); Write-Output 'FIX1 APPLIED' }

# Fix 2: closure returning an async block fails lifetime checks; call git_output directly
$old2 = @'
    async fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let dir = dir.to_path_buf();
            async move { git_output(&dir, args).await }
        };
        run(&["init"]).await.unwrap();
        run(&["config", "user.email", "afot@example.com"])
            .await
            .unwrap();
        run(&["config", "user.name", "AFOT"]).await.unwrap();
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        run(&["add", "."]).await.unwrap();
        run(&["commit", "-m", "init"]).await.unwrap();
    }
'@
$new2 = @'
    async fn init_repo(dir: &Path) {
        git_output(dir, &["init"]).await.unwrap();
        git_output(dir, &["config", "user.email", "afot@example.com"])
            .await
            .unwrap();
        git_output(dir, &["config", "user.name", "AFOT"]).await.unwrap();
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        git_output(dir, &["add", "."]).await.unwrap();
        git_output(dir, &["commit", "-m", "init"]).await.unwrap();
    }
'@
if (-not $c.Contains($old2)) { Write-Output 'OLD2 NOT FOUND' } else { $c = $c.Replace($old2, $new2); Write-Output 'FIX2 APPLIED' }

[System.IO.File]::WriteAllText($p, $c)
