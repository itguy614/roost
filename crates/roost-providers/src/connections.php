<?php
// The process is explicitly invoked for a trusted local project. Suppress
// ordinary bootstrap output and serialize only the allowlisted queue fields.
ob_start(static fn (string $buffer): string => '', 4096);
try {
    $root = ($roostSetup ?? false) ? '.' : getcwd();
    require $root . '/vendor/autoload.php';
    $app = require $root . '/bootstrap/app.php';
    $app->make(\Illuminate\Contracts\Console\Kernel::class)->bootstrap();
    $config = $app->make('config');
    $connections = $config->get('queue.connections', []);
    if (!is_array($connections)) {
        exit(2);
    }
    $result = ['default' => null, 'connections' => [], 'omitted_connections' => 0];
    $safe = static fn ($value): bool => is_string($value)
        && preg_match('/\A(?:[A-Za-z0-9]|\{)[A-Za-z0-9_:.{}-]{0,95}\z/D', $value) === 1
        && preg_match('/\A(?:ghp_|github_pat_|sk-|xox|akia|asia|eyj)/i', $value) !== 1;
    $default = $config->get('queue.default');
    $result['default'] = $safe($default) ? $default : null;
    if ($roostSetup ?? false) {
        $defaults = $result['default'] === null ? null : ($connections[$default] ?? null);
        $queue = is_array($defaults) ? ($defaults['queue'] ?? null) : null;
        $result['default_queue'] = $safe($queue) ? $queue : null;
        $result['php_version'] = PHP_VERSION;
        $result['laravel_version'] = $app->version();
    }
    foreach ($connections as $name => $settings) {
        if (!$safe($name) || count($result['connections']) >= 128) {
            ++$result['omitted_connections'];
            continue;
        }
        $driver = is_array($settings) ? ($settings['driver'] ?? null) : null;
        $result['connections'][] = ['name' => $name, 'driver' => $safe($driver) ? $driver : null];
    }
    $output = json_encode($result, JSON_THROW_ON_ERROR);
} catch (\Throwable $error) {
    exit(1);
}
ob_end_clean();
fwrite(STDOUT, $output);
