<?php

namespace Fixture;

use Symfony\Component\Messenger\MessageBusInterface;
use Symfony\Component\Messenger\Stamp\ReceivedStamp;
use Symfony\Component\Messenger\Stamp\TransportNamesStamp;

final class Publisher
{
    public function __construct(
        private readonly MessageBusInterface $commandBus,
        private readonly MessageBusInterface $queryBus,
    ) {}

    public function command(): void
    {
        $this->commandBus->dispatch(new Job());
    }

    public function throughCommand(): void
    {
        $this->dispatchCommand(message: new Job());
    }

    private function dispatchCommand(object $message): void
    {
        $copy = $message;
        $this->commandBus->dispatch($copy, [new ReceivedStamp('async')]);
        $this->commandBus->dispatch($copy, [new ReceivedStamp('override_only')]);
    }

    public function query(): void
    {
        $this->queryBus->dispatch(message: new Job(), stamps: [new TransportNamesStamp('override_only')]);
    }
}
