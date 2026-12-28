<?php
define('PASSWORD', $argv[1]);

function plain($value)
{
    if ($value instanceof Predis\Response\Status) {
        return (string) $value;
    }
    if ($value instanceof Predis\Response\Error) {
        return 'ERR: ' . $value->getMessage();
    }
    return is_array($value) ? array_map('plain', $value) : $value;
}

function out($name, $call)
{
    global $r;
    try {
        $value = $call();
        $text = json_encode(plain($value));
        if ($r instanceof Redis && $r->getLastError()) {
            $text = 'ERR: ' . $r->getLastError();
            $r->clearLastError();
        }
    } catch (Throwable $error) {
        $text = 'ERR: ' . $error->getMessage();
    }
    echo $name . "\t" . str_replace("\n", '~', $text) . "\n";
}

function sendAll($send)
{
    foreach (file('/clients/commands.txt', FILE_IGNORE_NEW_LINES) as $line) {
        [$name, $command] = explode("\t", $line);
        out($name, fn() => $send(explode(' ', $command)));
    }
}
