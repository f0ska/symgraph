<?php

namespace Fixture;

use Symfony\Component\Messenger\Attribute\AsMessageHandler;

#[AsMessageHandler(bus: 'query.bus')]
final class AutoHandler
{
    public function __invoke(Job $message): void {}
}
