<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventDispatcherInterface;

final class Processor
{
    public function __construct(private readonly array $options) {}

    public function process(EventDispatcherInterface $dispatcher, Store $store): void
    {
        $store->save();
        $store->save();
        $store->save(...);
        $dispatcher->dispatch(new Event(), 'fixture.named');
        $this->dispatch(new Event());
    }

    public function processByClass(EventDispatcherInterface $dispatcher): void
    {
        $dispatcher->dispatch(new Event());
    }

    public function dispatch(Event $event): void {}
}
