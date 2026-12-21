<?php

namespace Fixture;

interface Operation
{
    public function run(): void;
}

class Base implements Operation
{
    public function run(): void {}
}

final class Inherited extends Base {}

final class Alternate implements Operation
{
    public function run(): void {}
}

/** @template T */
final class Box
{
    /** @param T $value */
    public function __construct(private mixed $value) {}

    /** @return T */
    public function get(): mixed
    {
        return $this->value;
    }
}

function probe(Operation $contract, Inherited $inherited, Inherited|Alternate $union, string $selector): void
{
    $contract->run();
    $inherited->run();
    $union->run();
    $union->$selector();
    $box = new Box($inherited);
    $box->get()->run();
    helper();
    Listener::getSubscribedEvents();
}

function helper(): void {}

class WiredOperation
{
    public function __construct(private readonly Operation $operation) {}

    public function invoke(): void
    {
        $this->operation->run();
        $copy = $this->operation;
        $copy->run();
    }
}

class ConflictingOperation
{
    public function __construct(private readonly Operation $operation) {}

    public function invoke(): void
    {
        $this->operation->run();
    }
}

class ConfiguredOperation
{
    public function __construct(private readonly Operation $operation) {}

    public function configure(): void {}

    public function invoke(): void
    {
        $this->operation->run();
    }
}

class InlineOperation
{
    public function __construct(private readonly Operation $operation) {}

    public function invoke(): void
    {
        $this->operation->run();
    }
}

class OperationHolder
{
    public function __construct(private readonly array $operations) {}
}
