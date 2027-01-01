# Only inspect syntax. No invocation or interpolation of the input.
$ErrorActionPreference = 'Stop'
$ports = ConvertFrom-Json -InputObject $env:AFDATA_PIPELINE_PORTS
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.UTF8Encoding]::new($false, $true))
$tokens = $errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseInput($reader.ReadToEnd(), [ref]$tokens, [ref]$errors)
$issues = @(
    foreach ($cmd in $ast.FindAll({param($a) $a -is [System.Management.Automation.Language.CommandAst]}, $true)) {
        if ($cmd.GetCommandName() -notin 'afdata','afdata.exe' -or $cmd.CommandElements.Count -lt 2 -or $cmd.CommandElements[1].Extent.Text -ne 'bool') { continue }
        $parent = $cmd.Parent
        while ($null -ne $parent) {
            if ($parent -is [System.Management.Automation.Language.AssignmentStatementAst] -or $parent -is [System.Management.Automation.Language.StatementBlockAst]) { break }
            if ($parent.GetType().Name -in 'IfStatementAst','WhileStatementAst','PipelineChainAst','DoWhileStatementAst','DoUntilStatementAst') {
                @{rule_id='boolean_status'; line=$cmd.Extent.StartLineNumber; message='Capture bool --raw and check $LASTEXITCODE before comparing the value'}
                break
            }
            $parent = $parent.Parent
        }
    }
    foreach ($e in $errors) {
        @{rule_id='powershell_syntax'; line=$e.Extent.StartLineNumber; message=$e.ErrorId}
    }
    # The Windows PowerShell 5.1 binder converts a null String parameter
    # to an empty string. File.Replace rejects that backup path.
    if ($PSVersionTable.PSVersion.Major -eq 5) {
        $calls = $ast.FindAll({
            param($a)
            $a -is [System.Management.Automation.Language.InvokeMemberExpressionAst] -and
                $a.Static -and
                $a.Expression -is [System.Management.Automation.Language.TypeExpressionAst] -and
                $a.Expression.TypeName.FullName -in 'IO.File','System.IO.File' -and
                $a.Member -is [System.Management.Automation.Language.StringConstantExpressionAst] -and
                $a.Member.Value -eq 'Replace' -and
                $a.Arguments.Count -in 3,4 -and
                $a.Arguments[2] -is [System.Management.Automation.Language.VariableExpressionAst] -and
                $a.Arguments[2].VariablePath.UserPath -eq 'null'
        }, $true)
        foreach ($call in $calls) {
            @{rule_id='empty_backup_path'; line=$call.Extent.StartLineNumber; message='Windows PowerShell 5.1 binds $null as an empty backup path. Supply a distinct backup path.'}
        }
    }
    $blocks = $ast.FindAll({param($a) $a -is [System.Management.Automation.Language.NamedBlockAst] -or $a -is [System.Management.Automation.Language.StatementBlockAst]}, $true)
    foreach ($block in $blocks) {
        $pending = $null
        foreach ($statement in $block.Statements) {
            if ($statement.Find({param($a) $a -is [System.Management.Automation.Language.VariableExpressionAst] -and $a.VariablePath.UserPath -in 'LASTEXITCODE','?'}, $false)) {
                $pending = $null
            }
            $pipeline = $statement
            if ($statement -is [System.Management.Automation.Language.AssignmentStatementAst]) { $pipeline = $statement.Right }
            if ($pipeline -is [System.Management.Automation.Language.PipelineAst]) {
                # A native pipeline exposes one final status. A directly
                # connected stream consumer checks upstream completion itself.
                $previousNative = $false
                foreach ($item in $pipeline.PipelineElements) {
                    if ($item -is [System.Management.Automation.Language.CommandAst] -and $item.GetCommandName() -in 'afdata','afdata.exe') {
                        $elements = $item.CommandElements
                        $consumesStream = $previousNative -and $elements.Count -ge 2 -and
                            $elements[1].Extent.Text -cin $ports.consumers -and
                            ($elements.Extent.Text -join ' ') -cmatch '(?:^| )--from-events(?: |=)-(?: |$)' -and
                            !($elements.Extent.Text | Where-Object { ($_ -csplit '=', 2)[0] -cin $ports.sources })
                        if ($pending -and !$consumesStream) {
                            @{rule_id='unchecked_exit'; line=$pending; message='Read $LASTEXITCODE before the next afdata invocation'}
                        }
                        $pending = $item.Extent.StartLineNumber
                        $previousNative = $true
                    } else {
                        $previousNative = $false
                    }
                }
            }
            if ($pending -and $statement -is [System.Management.Automation.Language.ExitStatementAst] -and $statement.Pipeline.Extent.Text -eq '0') {
                @{rule_id='unchecked_exit'; line=$pending; message='Check $LASTEXITCODE before exit 0'}
                $pending = $null
            }
        }
    }
)
$commands = @(
    if ($env:AFDATA_RECORD_COMMANDS -eq '1') {
        foreach ($node in $ast.FindAll({param($a) $a -is [System.Management.Automation.Language.CommandAst]}, $true)) {
            $name = $node.GetCommandName()
            if ($name) { ,@($name, $node.Extent.StartLineNumber) }
        }
    }
)
# Record literal words and expansion boundaries. Never evaluate the source.
$invocations = @(
    foreach ($node in $ast.FindAll({param($a) $a -is [System.Management.Automation.Language.CommandAst]}, $true)) {
        $name = $node.GetCommandName()
        if ($name -notin 'afdata','afdata.exe','Invoke-Afdata','Test-Afdata','Invoke-AfdataStep') { continue }
        $argv = @()
        if ($name -eq 'Test-Afdata') { $argv += @{Literal='bool'} }
        foreach ($element in ($node.CommandElements | Select-Object -Skip 1)) {
            if ($element -is [System.Management.Automation.Language.StringConstantExpressionAst]) {
                $argv += @{Literal=$element.Value}
            } elseif ($element -is [System.Management.Automation.Language.CommandParameterAst] -and $null -eq $element.Argument) {
                $argv += @{Literal=$element.Extent.Text}
            } else {
                # A native argument may be an array or omitted altogether.
                $argv += 'Many'
            }
        }
        ,@($node.Extent.StartLineNumber, $argv)
    }
)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
ConvertTo-Json -InputObject @($issues, $commands, $invocations) -Depth 5 -Compress
